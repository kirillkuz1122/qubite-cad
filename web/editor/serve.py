#!/usr/bin/env python3
"""Run the narrow Qubite CAD proof on IPv4 loopback only."""

import argparse
import base64
import copy
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

WEB = Path(__file__).resolve().parents[1]
CSP = (
    "default-src 'self'; connect-src 'self'; script-src 'self'; style-src 'self'; "
    "font-src 'self'; worker-src 'self'; frame-src 'self'; frame-ancestors 'self'; "
    "object-src 'none'; base-uri 'none'; form-action 'none'"
)
STATIC = {
    "/": "editor/index.html",
    "/editor/": "editor/index.html",
    "/editor/index.html": "editor/index.html",
    "/editor/app.mjs": "editor/app.mjs",
    "/editor/styles.css": "editor/styles.css",
    **{f"/{n}": n for n in (
        "index.html", "app.mjs", "icon.svg", "loader.mjs", "render.mjs",
        "stl.mjs", "styles.css", "embed.mjs"
    )},
}
MIME = {".html": "text/html; charset=utf-8", ".mjs": "text/javascript; charset=utf-8",
        ".css": "text/css; charset=utf-8", ".svg": "image/svg+xml"}
LIMITS = {"width": (24, 120), "hole": (4, 14)}
MAX_REQUEST = 256
MAX_STL = 2 * 1024 * 1024


def strict_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("Повторяющийся параметр.")
        result[key] = value
    return result


def validated_parameters(raw):
    obj = json.loads(raw.decode("utf-8"), object_pairs_hook=strict_object)
    if type(obj) is not dict or set(obj) != set(LIMITS):
        raise ValueError("Нужны только ширина и диаметр отверстия.")
    for key, (low, high) in LIMITS.items():
        value = obj[key]
        if type(value) not in (int, float) or not low <= value <= high or not math.isfinite(value):
            raise ValueError("Ширина: 24–120 мм; диаметр: 4–14 мм.")
    return obj


def apply_parameters(template, parameters):
    part = copy.deepcopy(template)
    features = {feature["name"]: feature for feature in part["features"]}
    width, radius = parameters["width"], parameters["hole"] / 2
    for name in ("plate", "wall"):
        features[name]["size"][1] = width
    for name in ("mount_hole_l", "mount_hole_r"):
        features[name]["radius"] = radius
    return part


def generate(qc, template, parameters):
    part = apply_parameters(template, parameters)
    with tempfile.TemporaryDirectory(prefix="qubite-cad-web-") as tmp:
        cwd = Path(tmp)
        source, target = cwd / "part.json", cwd / "part.stl"
        source.write_text(json.dumps(part, ensure_ascii=False), encoding="utf-8")
        subprocess.run(
            [str(qc), "export", str(source), "--format", "stl", "-o", str(target)],
            cwd=cwd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL, timeout=15, check=True,
        )
        with target.open("rb") as stream:
            mesh = stream.read(MAX_STL + 1)
        if not 84 <= len(mesh) <= MAX_STL:
            raise ValueError("Размер сетки вне допуска.")
        count = struct.unpack_from("<I", mesh, 80)[0]
        if count == 0 or len(mesh) != 84 + 50 * count:
            raise ValueError("Нативный экспорт не вернул целый бинарный STL.")
        return {"part": part, "stl": base64.b64encode(mesh).decode("ascii")}


class LoopbackServer(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 16


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(4.0)

    def log_message(self, fmt, *args):
        # Do not log model parameters, paths/query strings or file names.
        pass

    @property
    def allowed_host(self):
        return f"127.0.0.1:{self.server.server_port}"

    def reply(self, status, data, mime, *, head=False):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Content-Security-Policy", CSP)
        self.end_headers()
        if not head:
            try:
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError, socket.timeout):
                pass

    def send_json(self, status, obj, *, head=False):
        self.reply(status, json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode(),
                   "application/json; charset=utf-8", head=head)

    def reject(self, status, message, *, head=False):
        self.send_json(status, {"error": message}, head=head)

    def checked_route(self):
        # Host is checked even for static assets. Reject absolute-form request
        # targets and doubled slashes; route by exact pathname, not query or filesystem.
        hosts = self.headers.get_all("Host", [])
        if hosts != [self.allowed_host]:
            return None
        if not self.path.startswith("/") or self.path.startswith("//"):
            return None
        return urlsplit(self.path).path

    def do_GET(self):
        self.serve_static()

    def do_HEAD(self):
        self.serve_static(head=True)

    def serve_static(self, *, head=False):
        route = self.checked_route()
        if route is None:
            self.reject(HTTPStatus.FORBIDDEN, "Нужен локальный адрес 127.0.0.1.", head=head)
            return
        if route not in STATIC:
            self.reject(HTTPStatus.NOT_FOUND, "Страница не найдена.", head=head)
            return
        path = WEB / STATIC[route]
        self.reply(HTTPStatus.OK, path.read_bytes(), MIME[path.suffix], head=head)

    def do_POST(self):
        route = self.checked_route()
        origins = self.headers.get_all("Origin", [])
        if route is None or origins != [f"http://{self.allowed_host}"]:
            self.reject(HTTPStatus.FORBIDDEN, "Генерация разрешена только локальной странице.")
            return
        if route != "/api/bracket":
            self.reject(HTTPStatus.NOT_FOUND, "Метод не найден.")
            return
        if self.headers.get_content_type() != "application/json":
            self.reject(HTTPStatus.UNSUPPORTED_MEDIA_TYPE, "Ожидается JSON.")
            return
        sizes = self.headers.get_all("Content-Length", [])
        if self.headers.get("Transfer-Encoding") is not None or len(sizes) != 1 or not sizes[0].isascii() or not sizes[0].isdigit():
            self.reject(HTTPStatus.BAD_REQUEST, "Нужна длина запроса.")
            return
        if len(sizes[0]) > 3 or not 1 <= int(sizes[0]) <= MAX_REQUEST:
            self.reject(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, "Слишком большой запрос.")
            return
        try:
            raw = self.rfile.read(int(sizes[0]))
            if len(raw) != int(sizes[0]):
                raise ValueError("Обрезанный запрос.")
            parameters = validated_parameters(raw)
        except (ValueError, socket.timeout, RecursionError):
            self.reject(HTTPStatus.BAD_REQUEST, "Введите ширину 24–120 мм и диаметр 4–14 мм.")
            return
        if not self.server.generation.acquire(blocking=False):
            self.reject(HTTPStatus.SERVICE_UNAVAILABLE, "Идёт пересчёт. Повторите через секунду.")
            return
        try:
            result = generate(self.server.qc, self.server.template, parameters)
        except (ValueError, OSError, subprocess.SubprocessError):
            self.reject(HTTPStatus.UNPROCESSABLE_ENTITY, "Не удалось пересчитать деталь в Qubite CAD.")
        else:
            self.send_json(HTTPStatus.OK, result)
        finally:
            self.server.generation.release()


def read_template():
    template = json.loads((WEB.parent / "examples/parts/bracket.json").read_text(encoding="utf-8"))
    signature = [(f["name"], f["type"], f["mode"]) for f in template["features"]]
    if template["schema_version"] != 1 or template["units"] != "mm" or signature != [
        ("plate", "box", "add"), ("wall", "box", "add"),
        ("mount_hole_l", "cylinder", "cut"), ("mount_hole_r", "cylinder", "cut"),
    ]:
        raise ValueError("Формат существующего bracket.json изменился.")
    return template


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qc", required=True, help="Путь к собранному qubite-cad.")
    parser.add_argument("--port", type=int, default=8766)
    args = parser.parse_args()
    qc = Path(args.qc).resolve()
    if not qc.is_file():
        parser.error("Укажите файл собранного qubite-cad.")
    template = read_template()
    with LoopbackServer(("127.0.0.1", args.port), Handler) as server:
        server.qc = qc
        server.template = template
        server.generation = threading.Semaphore(1)
        print(f"http://127.0.0.1:{server.server_port}/editor/", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
