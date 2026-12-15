#!/usr/bin/env python3
"""Model a parametric 3D-printable angle bracket via MCP stdio and qc CLI."""

import argparse
import contextlib
import json
import math
from pathlib import Path
from queue import Empty, Queue
import struct
import subprocess
import tempfile
from threading import Thread
import xml.etree.ElementTree as ET
import zipfile


TIMEOUT = 45
TOLERANCE = 0.02
PART = "bracket.part.json"
REQUIRED_TOOLS = {
    "new_part", "apply_edits", "set_parameters", "evaluate", "save_part",
    "open_part", "export_stl",
}


def require(condition, detail):
    if not condition:
        raise RuntimeError(detail)


@contextlib.contextmanager
def output_dir(path):
    if path:
        root = Path(path).resolve()
        root.mkdir()  # Never overwrite an existing workspace.
        yield root
    else:
        with tempfile.TemporaryDirectory(prefix="qubite-agent-bracket-") as tmp:
            yield Path(tmp)


class Mcp:
    """Small newline-delimited JSON-RPC client; genuine subprocess stdio."""

    def __init__(self, binary, root):
        self.binary, self.root = binary, root
        self.responses = Queue()
        self.id = 0

    def _read(self):
        try:
            for line in self.proc.stdout:
                self.responses.put(line)
        finally:
            self.responses.put(None)

    def __enter__(self):
        self.proc = subprocess.Popen(
            [self.binary, "--root", self.root], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, text=True, encoding="utf-8", bufsize=1,
        )
        self.reader = Thread(target=self._read, daemon=True)
        self.reader.start()
        return self

    def __exit__(self, *error):
        with contextlib.suppress(BrokenPipeError):
            self.proc.stdin.close()
        try:
            status = self.proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
            status = "did not shut down after EOF"
        self.reader.join(timeout=2)
        self.proc.stdout.close()
        if error[0] is None:
            require(status == 0, f"qc-mcp shutdown: {status}")

    def send(self, payload):
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", **payload}) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.id += 1
        self.send({"id": self.id, "method": method, "params": params})
        try:
            line = self.responses.get(timeout=TIMEOUT)
        except Empty as err:
            raise TimeoutError(f"MCP {method} timed out") from err
        require(line is not None, f"MCP {method}: server closed stdout")
        response = json.loads(line)
        require(response.get("jsonrpc") == "2.0" and response.get("id") == self.id,
                f"MCP {method}: unexpected response {response}")
        require("error" not in response, f"MCP {method}: {response}")
        return response["result"]

    def initialize(self):
        result = self.request("initialize", {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "qubite-agent-bracket", "version": "1.0"},
        })
        require(result.get("protocolVersion") == "2025-06-18", str(result))
        self.send({"method": "notifications/initialized"})
        tools = {}
        params = {}
        cursors = set()
        while True:
            result = self.request("tools/list", params)
            tools.update((t["name"], t["inputSchema"]) for t in result["tools"])
            cursor = result.get("nextCursor")
            if not cursor:
                break
            require(cursor not in cursors, "tools/list repeated a page cursor")
            cursors.add(cursor)
            params = {"cursor": cursor}
        require(REQUIRED_TOOLS <= tools.keys(), f"Missing tools: {REQUIRED_TOOLS - tools.keys()}")
        return len(tools)

    def call(self, name, args, expected_error=None):
        result = self.request("tools/call", {"name": name, "arguments": args})
        data = result["structuredContent"]
        if expected_error is None:
            require(result.get("isError") is False, f"{name}: {data}")
        else:
            error = data.get("error", {})
            require(result.get("isError") is True
                    and error.get("code") == expected_error
                    and error.get("message"), f"{name}: expected {expected_error}, got {result}")
            return error
        return data


def cli(binary, workspace, *args, expected_error=False):
    run = subprocess.run([binary, "--json", *args], cwd=workspace, capture_output=True,
                         encoding="utf-8", timeout=TIMEOUT, check=False)
    if expected_error:
        require(run.returncode != 0, f"CLI unexpectedly succeeded: {args}")
        result = json.loads(run.stderr)
        require(isinstance(result, dict) and result, f"CLI error was not an object: {result}")
        return result
    require(run.returncode == 0, f"CLI {args}: {run.returncode}: {run.stderr}")
    return json.loads(run.stdout)


def bracket_edits():
    return [
        {"op": "set_parameters", "parameters": {
            "width": 48, "depth": 32, "rise": 20, "thickness": 4,
            "hole_diameter": 6, "hole_radius": "hole_diameter / 2",
        }},
        {"op": "add_feature", "feature": {
            "type": "box", "name": "Base", "size": ["width", "depth", "thickness"],
            "at": [0, 0, "thickness / 2"],
        }},
        {"op": "add_feature", "feature": {
            "type": "box", "name": "Upright", "size": ["width", "thickness", "rise"],
            "at": [0, "(thickness - depth) / 2", "rise / 2"],
        }},
        {"op": "add_feature", "feature": {
            "type": "cylinder", "name": "Mounting hole", "radius": "hole_radius",
            "height": "thickness + 2", "at": [0, "depth / 4", -1], "mode": "cut",
        }},
    ]


def verify_geometry(geometry, width, diameter):
    expect_volume = width * (32 * 4 + 4 * (20 - 4)) - math.pi * (diameter / 2)**2 * 4
    size = geometry["size_mm"]
    require(len(size) == 3 and all(math.isclose(a, b, abs_tol=0.005)
                                   for a, b in zip(size, [width, 32, 20])),
            f"Wrong dimensions: {size}")
    volume = geometry["volume_mm3"]
    require(math.isclose(volume, expect_volume, abs_tol=0.05),
            f"Wrong volume: observed {volume:.6f}, expected {expect_volume:.6f}")
    return volume


def check_bounds(vertices, size):
    require(vertices and all(len(v) == 3 and all(map(math.isfinite, v)) for v in vertices),
            "No vertices or nonfinite vertex in export")
    minimum = [min(v[i] for v in vertices) for i in range(3)]
    maximum = [max(v[i] for v in vertices) for i in range(3)]
    require(abs(minimum[2]) < 0.02 and all(math.isclose(b-a, n, abs_tol=0.02)
                                          for a, b, n in zip(minimum, maximum, size)),
            f"Unexpected mesh bounds {minimum} → {maximum} (expected {size})")


def check_mesh_volume(faces, expected):
    def six_times_volume(triangle):
        a, b, c = triangle
        return (a[0]*(b[1]*c[2] - b[2]*c[1])
                + a[1]*(b[2]*c[0] - b[0]*c[2])
                + a[2]*(b[0]*c[1] - b[1]*c[0]))

    signed_volume = math.fsum(map(six_times_volume, faces)) / 6
    require(math.isclose(signed_volume, expected, rel_tol=0.01),
            f"Exported mesh volume/winding: found {signed_volume:.3f}, expected {expected:.3f}")


def inspect_stl(path, size, volume):
    raw = path.read_bytes()
    require(len(raw) >= 84, "Truncated binary STL")
    count, = struct.unpack_from("<I", raw, 80)
    require(count > 0 and len(raw) == 84 + 50 * count, "Invalid binary STL length")
    points = []
    for _, _, _, x1, y1, z1, x2, y2, z2, x3, y3, z3, _ in struct.iter_unpack("<12fH", raw[84:]):
        points.extend([(x1, y1, z1), (x2, y2, z2), (x3, y3, z3)])
    check_bounds(points, size)
    check_mesh_volume(zip(points[::3], points[1::3], points[2::3]), volume)
    return count


def inspect_3mf(path, size, volume):
    with zipfile.ZipFile(path) as archive:
        require({"[Content_Types].xml", "_rels/.rels"} <= set(archive.namelist()),
                "Missing required 3MF OPC metadata")
        root = ET.fromstring(archive.read("3D/3dmodel.model"))
    ns = {"m": "http://schemas.microsoft.com/3dmanufacturing/core/2015/02"}
    require(root.attrib.get("unit") == "millimeter", f"3MF units: {root.attrib}")
    objects = root.findall("m:resources/m:object", ns)
    require(len(objects) == 1, "Expected exactly one 3MF object")
    item = root.findall("m:build/m:item", ns)
    require(len(item) == 1 and item[0].attrib["objectid"] == objects[0].attrib["id"],
            "Build does not reference the mesh")
    mesh = objects[0].find("m:mesh", ns)
    require(mesh is not None, "Missing 3MF object mesh")
    vertices = [tuple(float(v.attrib[a]) for a in ("x", "y", "z"))
                for v in mesh.findall("m:vertices/m:vertex", ns)]
    transform = [float(x) for x in item[0].attrib.get(
        "transform", "1 0 0 0 1 0 0 0 1 0 0 0").split()]
    require(len(transform) == 12, "Invalid 3MF build transform")
    actual_positions = [tuple(sum(transform[3*j+i]*v[j] for j in range(3)) + transform[9+i]
                              for i in range(3)) for v in vertices]
    check_bounds(actual_positions, size)
    triangles = [tuple(int(t.attrib[k]) for k in ("v1", "v2", "v3"))
                 for t in mesh.findall("m:triangles/m:triangle", ns)]
    require(triangles and all(len(set(ids)) == 3 and min(ids) >= 0 and max(ids) < len(vertices)
                              for ids in triangles), "Invalid 3MF triangle indices")
    check_mesh_volume((tuple(actual_positions[i] for i in ids) for ids in triangles), volume)
    return len(triangles)


def workflow(server, qc, root):
    with Mcp(server, root) as mcp:
        tools = mcp.initialize()
        created = mcp.call("new_part", {"name": "Agent bracket", "path": PART})
        doc = {"part_id": created["part_id"]}
        built = mcp.call("apply_edits", {
            **doc, "expected_revision": created["revision"], "edits": bracket_edits(),
            "idempotency_key": "create-bracket-v1",
        })
        revision = built["revision"]
        before = mcp.call("evaluate", doc)
        require(before["active_features"] == 3, f"Wrong feature count: {before}")
        initial_volume = verify_geometry(before["geometry"], 48, 6)

        invalid = mcp.call("apply_edits", {
            **doc, "expected_revision": revision, "edits": [
                {"op": "set_parameters", "parameters": {"width": 60}},
                {"op": "add_feature", "feature": {"type": "box", "size": [1, -1, 1]}},
            ],
        }, expected_error="E_ARG")
        require(invalid.get("path", "").startswith("/edits/1"),
                f"Expected diagnostic path on failed second edit: {invalid}")
        mcp.call("set_parameters", {
            **doc, "expected_revision": created["revision"], "parameters": {"width": 62},
        }, expected_error="E_CONFLICT")
        rolled_back = mcp.call("evaluate", doc)
        require(rolled_back["revision"] == revision and rolled_back["active_features"] == 3,
                f"Failed transaction mutated state: {rolled_back}")
        verify_geometry(rolled_back["geometry"], 48, 6)

        changed = mcp.call("set_parameters", {
            **doc, "expected_revision": revision,
            "parameters": {"width": 56, "hole_diameter": 8},
        })
        require(changed["revision"] == revision + 1 and changed["parameters"]["hole_radius"] == 4,
                f"Resize or expression unexpectedly failed: {changed}")
        edited_volume = verify_geometry(mcp.call("evaluate", doc)["geometry"], 56, 8)
        mcp.call("save_part", {**doc, "expected_revision": changed["revision"]})
        stl = mcp.call("export_stl", {
            **doc, "path": "bracket.stl", "tolerance_mm": TOLERANCE,
        })
        stl_triangles = inspect_stl(root / "bracket.stl", [56, 32, 20], edited_volume)
        require(stl_triangles == stl["triangles"], f"STL metadata disagrees with file: {stl}")

    # New process and the other supported interface: edit the model saved by MCP.
    raw = (root / PART).read_bytes()
    cli(qc, root, "params", "set", PART, "width=-5", "--geometry", expected_error=True)
    require((root / PART).read_bytes() == raw, "Failed CLI edit changed the saved document")
    cli(qc, root, "params", "set", PART, "width=60", "--geometry")
    cli(qc, root, "params", "set", PART, "hole_diameter=10", "--geometry")
    measured = cli(qc, root, "measure", PART)
    final_volume = verify_geometry(measured, 60, 10)
    printed = cli(qc, root, "check-print", PART, "--tolerance", str(TOLERANCE))
    require(printed["verdict"] == "ok" and printed["checks"]["mesh"]["ok"],
            f"Print mesh is not ready: {printed}")
    cli(qc, root, "export", PART, "--format", "3mf", "--out", "bracket.3mf",
        "--place-on-bed", "--stl-tolerance", str(TOLERANCE))
    mf_triangles = inspect_3mf(root / "bracket.3mf", [60, 32, 20], final_volume)

    # Restarting MCP matters: this verifies the saved expressions, not live cache.
    with Mcp(server, root) as mcp:
        mcp.initialize()
        reopened = mcp.call("open_part", {"path": PART})
        reopened_geometry = mcp.call("evaluate", {"part_id": reopened["part_id"]})["geometry"]
        verify_geometry(reopened_geometry, 60, 10)
    return {
        "mcp_tools_discovered": tools,
        "initial_volume_mm3": round(initial_volume, 3),
        "mcp_edited_volume_mm3": round(edited_volume, 3),
        "cli_edited_volume_mm3": round(final_volume, 3),
        "final_size_mm": [60, 32, 20],
        "mcp_atomic_rollback": "E_ARG",
        "mcp_stale_revision": "E_CONFLICT",
        "cli_failed_edit_preserved_file": True,
        "cli_print_verdict": printed["verdict"],
        "stl_triangles": stl_triangles,
        "3mf_triangles": mf_triangles,
        "reopened_in_fresh_mcp": True,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mcp", required=True, help="path to the qc-mcp executable")
    parser.add_argument("--qc", required=True, help="path to the qc / qubite-cad executable")
    parser.add_argument("--output", help="new directory for the three output files (default: temporary)")
    args = parser.parse_args()
    with output_dir(args.output) as root:
        print(json.dumps(workflow(Path(args.mcp).resolve(), Path(args.qc).resolve(), root), indent=2))


if __name__ == "__main__":
    main()
