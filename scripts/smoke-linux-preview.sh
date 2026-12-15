#!/usr/bin/env bash
set -euo pipefail
if [[ $# != 2 ]]; then echo "usage: $0 ARCHIVE CHECK_DIRECTORY" >&2; exit 2; fi
archive="$(realpath -- "$1")"
if [[ -e "$2" ]]; then
    echo "Smoke directory must not exist: $2" >&2
    exit 2
fi
mkdir -p -- "$2"
check="$(realpath -- "$2")"
work="$check/work"
mkdir -p -- "$work"
(cd -- "$(dirname -- "$archive")" && sha256sum -c "$(basename -- "$archive").sha256")
tar -xzf "$archive" -C "$check"
pkg="$check/$(basename -- "$archive" .tar.gz)"
(cd -- "$pkg" && sha256sum -c BIN-SHA256SUMS)
# Never rely on source-tree binaries or a user's own application settings.
test -r "$pkg/THIRD-PARTY/OCCT-LICENSE-LGPL-2.1.txt"
test -r "$pkg/THIRD-PARTY/OCCT-LGPL-EXCEPTION.txt"
test -r "$pkg/THIRD-PARTY/cadrum-MIT.txt"
export XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache" QC_CONFIG_DIR="$work/qcconfig"
mkdir -p -- "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME"
cd -- "$work"
"$pkg/qc-gui" --help > gui-help.txt
"$pkg/qubite-cad" template list > templates.txt
test -s templates.txt
fixture="$pkg/examples/parts/plate_hole.json"
"$pkg/qubite-cad" --json info "$fixture" > source.json
"$pkg/qubite-cad" validate "$fixture"
"$pkg/qubite-cad" export "$fixture" -f step -o sample.step
"$pkg/qubite-cad" import sample.step -o reopened.json
"$pkg/qubite-cad" --json info reopened.json > imported.json
"$pkg/qubite-cad" validate reopened.json
"$pkg/qubite-cad" export reopened.json -f 3mf -o sample.3mf
"$pkg/qc-mcp" --dump-tools > mcp-catalog.json
"$pkg/qc-mcp" --root "$work" > mcp.jsonl <<'MCP'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"preview-smoke","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
MCP
python3 - <<'PY'
import json, math, zipfile, xml.etree.ElementTree as ET
from pathlib import Path
src, imported = [json.loads(Path(p).read_text()) for p in ("source.json", "imported.json")]
assert src["evaluated"] and imported["evaluated"] and imported["step_import"]
assert math.isclose(src["volume"], imported["volume"], rel_tol=1e-5), (src["volume"], imported["volume"])
with zipfile.ZipFile("sample.3mf") as f:
    assert f.testzip() is None
    model = ET.fromstring(f.read("3D/3dmodel.model"))
    verts = model.findall(".//{*}vertex")
    faces = model.findall(".//{*}triangle")
    assert len(verts) > 8 and len(faces) > 12
replies = {v["id"]: v for line in Path("mcp.jsonl").read_text().splitlines() if (v := json.loads(line)).get("id") is not None}
assert "result" in replies[1] and replies[2]["result"]["tools"]
print(json.dumps({"step_volume_mm3": imported["volume"], "triangle_count_3mf": len(faces), "mcp_tools": len(replies[2]["result"]["tools"])}))
PY
python3 - "$pkg/qc-web" <<'WEBPROOF'
import json, re, select, subprocess, sys
from urllib.request import build_opener, ProxyHandler, Request
from urllib.parse import urlparse
from urllib.error import HTTPError
from pathlib import Path

with subprocess.Popen([sys.argv[1]], stdout=subprocess.PIPE) as p:
    try:
        assert select.select([p.stdout], [], [], 10)[0], "no loopback URL"
        url = p.stdout.readline().decode().strip()
        address = urlparse(url)
        assert address.scheme == "http" and address.hostname == "127.0.0.1"
        origin = f"{address.scheme}://{address.netloc}"
        client = build_opener(ProxyHandler({}))
        with client.open(url, timeout=10) as r:
            assert r.status == 200 and r.headers["Cache-Control"] == "no-store"
            assert "frame-ancestors 'none'" in r.headers["Content-Security-Policy"]
            page = r.read().decode()
        token = re.search(r'<meta name="qubite-local" content="([A-Za-z0-9_-]{40,})">', page)[1]
        def call(action, document=None, attach_token=True):
            headers = {"Content-Type": "application/json", "Origin": origin}
            if attach_token:
                headers["X-Qubite-Local"] = token
            data = json.dumps(dict(version=1, action=action, document=document)).encode()
            with client.open(Request(origin+"/api/local/command", data, headers), timeout=15) as result:
                return json.load(result)
        try:
            call({"id":"transport.describe"}, attach_token=False)
            raise AssertionError("request without token unexpectedly accepted")
        except HTTPError as err:
            assert err.code == 403
        descriptor = call({"id":"transport.describe"})
        assert "solid.extrude" in json.dumps(descriptor)
        part = call({"id":"solid.extrude", "profile":{"type":"polygon","points":[[-25,-15],[25,-15],[25,15],[-25,15]]}, "height":12})
        assert part["mesh"]["positions"] and part["mesh"]["indices"]
        positions = part["mesh"]["positions"]
        dimensions = tuple(max(axis)-min(axis) for axis in zip(*positions))
        assert dimensions == (50, 30, 12), dimensions
        saved = part["document"]
        work = Path("web-saved.json")
        work.write_text(saved)
        reopened = call({"id":"document.open"},document=work.read_text())
        assert len(part["history"]) == len(reopened["history"]) == 1
        assert part["mesh"]["positions"] == reopened["mesh"]["positions"]
        print("Packaged loopback HTTP: auth, CAD worker, 50×30×12 extrusion, JSON save/reopen verified")
    finally:
        p.terminate()
        p.wait(timeout=10)
WEBPROOF
printf '\nVerified extracted package: %s\n' "$pkg"
cat "$pkg/BUILD-INFO.txt"
if [[ -n "${QC_PREVIEW_MAX_GLIBC:-}" ]]; then
    required="$(sed -n 's/^required_max_glibc_symbol=GLIBC_//p' "$pkg/BUILD-INFO.txt")"
    [[ -n "$required" ]] && [[ "$(printf '%s\n' "$required" "$QC_PREVIEW_MAX_GLIBC" | sort -V | tail -1)" == "$QC_PREVIEW_MAX_GLIBC" ]] || {
        echo "Archive requires glibc $required; limit is $QC_PREVIEW_MAX_GLIBC" >&2
        exit 1
    }
fi
