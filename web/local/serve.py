#!/usr/bin/env python3
"""Start Qubite CAD's single-user workbench on the current computer only."""
import argparse
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import threading
import webbrowser

WEB = Path(__file__).resolve().parents[1]
ROOT = WEB.parent
WALL_TIMEOUT = 15
MAX_REQUEST = 96 * 1024  # Match examples/web_command.rs.
MAX_REPLY = 4 * 1024 * 1024
ACTIONS = {"transport.describe", "document.open", "solid.extrude"}
FILES = {
    "/": "local/index.html",
    "/local/start.mjs": "local/start.mjs",
    "/local/page.css": "local/page.css",
    "/workbench.css": "workbench.css",
    "/workbench.mjs": "workbench.mjs",
    "/render.mjs": "render.mjs",
    "/stl.mjs": "stl.mjs",
    **{f"/assets/{p.name}": f"assets/{p.name}" for p in (WEB / "assets").glob("*.svg")},
}
TYPES = {".html": "text/html; charset=utf-8", ".css": "text/css",
         ".mjs": "text/javascript", ".svg": "image/svg+xml"}
CSP = (
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; "
    "font-src 'self'; connect-src 'self'; object-src 'none'; frame-src 'none'; "
    "frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
)


def native_worker(executable, cwd, payload):
    """Fixed executable, no shell/argv from the browser, bounded stdout and lifetime."""
    with subprocess.Popen(
        [str(executable)], cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    ) as worker:
        timeout = threading.Event()

        def kill_on_timeout():
            timeout.set()
            worker.kill()

        timer = threading.Timer(WALL_TIMEOUT, kill_on_timeout)
        timer.start()
        try:
            worker.stdin.write(payload)
            worker.stdin.close()
            output = worker.stdout.read(MAX_REPLY + 1)
            if len(output) > MAX_REPLY:
                worker.kill()
                raise ValueError("kernel output too large")
            if worker.wait() or timeout.is_set():
                raise RuntimeError("kernel stopped or timed out")
            result = json.loads(output)
            if not isinstance(result, dict) or result.get("version") != 1:
                raise ValueError("invalid kernel reply")
            return output
        finally:
            timer.cancel()
            if worker.poll() is None:
                worker.kill()


class LocalServer(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 12

    def process_request(self, connection, address):
        if not self.connections.acquire(blocking=False):
            self.shutdown_request(connection)
            return
        try:
            super().process_request(connection, address)
        except BaseException:
            self.connections.release()
            raise

    def process_request_thread(self, connection, address):
        try:
            super().process_request_thread(connection, address)
        finally:
            self.connections.release()


class LocalHandler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(4.0)

    def log_message(self, _format, *_args):
        # Keep payloads, local project names and capabilities out of logs.
        pass

    def send_body(self, status, content, mime, *, head=False):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(content)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Security-Policy", CSP)
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Connection", "close")
        self.end_headers()
        if not head:
            try:
                self.wfile.write(content)
            except (BrokenPipeError, ConnectionResetError, socket.timeout):
                pass

    def error(self, code, message, *, head=False):
        payload = json.dumps({"version": 1, "error": message}).encode("utf-8")
        self.send_body(code, payload, "application/json; charset=utf-8", head=head)

    def valid_host(self):
        return self.headers.get_all("Host") == [self.server.host_header]

    def do_GET(self):
        self.static()

    def do_HEAD(self):
        self.static(head=True)

    def static(self, *, head=False):
        if not self.valid_host():
            self.error(403, "Откройте напечатанный адрес 127.0.0.1.", head=head)
            return
        name = FILES.get(self.path)
        if name is None:
            self.error(404, "Страница не найдена.", head=head)
            return
        file = WEB / name
        content = file.read_bytes()
        if self.path == "/":
            content = content.replace(b"__LOCAL_CAPABILITY__", self.server.token.encode("ascii"))
        self.send_body(200, content, TYPES[file.suffix], head=head)

    def do_POST(self):
        if self.path != "/api/local/command":
            self.error(404, "Метод не найден.")
            return
        nonce = self.headers.get_all("X-Qubite-Local", [])
        if (not self.valid_host() or self.headers.get_all("Origin") != [self.server.origin]
                or len(nonce) != 1 or not nonce[0].isascii()
                or not hmac.compare_digest(nonce[0], self.server.token)):
            self.error(403, "Команда разрешена только этой локальной странице.")
            return
        sizes = self.headers.get_all("Content-Length", [])
        if (self.headers.get_content_type() != "application/json"
                or self.headers.get("Transfer-Encoding") is not None
                or len(sizes) != 1 or not sizes[0].isascii() or not sizes[0].isdigit()):
            self.error(400, "Нужен JSON с длиной запроса.")
            return
        if len(sizes[0]) > 6 or not 1 <= int(sizes[0]) <= MAX_REQUEST:
            self.error(413, "Команда превышает 96 КиБ.")
            return
        try:
            size = int(sizes[0])
            payload = self.rfile.read(size)
            if len(payload) != size:
                raise ValueError("truncated")
            request = json.loads(payload)
            if (not isinstance(request, dict) or request.get("version") != 1
                    or not isinstance(request.get("action"), dict)
                    or request["action"].get("id") not in ACTIONS):
                raise ValueError("invalid envelope")
        except (ValueError, TypeError, RecursionError, socket.timeout):
            self.error(400, "Локальная команда CAD не распознана.")
            return

        if not self.server.job.acquire(blocking=False):
            self.error(503, "Ядро занято. Повторите после завершения пересчёта.")
            return
        try:
            with tempfile.TemporaryDirectory(prefix="qubite-cad-local-") as cwd:
                output = native_worker(self.server.worker, cwd, payload)
        except (OSError, RuntimeError, ValueError, RecursionError):
            self.error(503, "Ядро не ответило в пределах локального бюджета.")
        else:
            self.send_body(200, output, "application/json; charset=utf-8")
        finally:
            self.server.job.release()


def default_worker():
    executable = "web_command.exe" if os.name == "nt" else "web_command"
    # The quick start builds the debug example. An old release build
    # must not silently shadow it; --worker always opts into a specific binary.
    for profile in ("debug", "release"):
        path = ROOT / "target" / profile / "examples" / executable
        if path.is_file():
            return path
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, default=default_worker(),
                        help="Path to the compiled examples/web_command executable.")
    parser.add_argument("--port", type=int, default=0, help="Local port (default: free port).")
    parser.add_argument("--open", action="store_true", help="Open the loopback address in the browser.")
    args = parser.parse_args()
    if args.worker is None or not args.worker.is_file():
        parser.error("Build with cargo build --locked --example web_command or pass --worker.")
    if not 0 <= args.port <= 65535:
        parser.error("--port must be 0..65535")
    with LocalServer(("127.0.0.1", args.port), LocalHandler) as server:
        server.host_header = f"127.0.0.1:{server.server_port}"
        server.origin = f"http://{server.host_header}"
        server.worker = args.worker.resolve()
        server.token = secrets.token_urlsafe(32)
        server.connections = threading.BoundedSemaphore(12)
        server.job = threading.BoundedSemaphore(1)
        print(f"{server.origin}/", flush=True)
        if args.open:
            threading.Thread(target=webbrowser.open, args=(f"{server.origin}/",), daemon=True).start()
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
