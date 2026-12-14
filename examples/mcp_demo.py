#!/usr/bin/env python3
"""Демо: «агент» собирает кронштейн через MCP-сервер qc-mcp.

Запуск:  python3 examples/mcp_demo.py [путь-к-qc-mcp] [рабочий-каталог]
Скрипт говорит с qc-mcp по stdio (JSON-RPC 2.0), как это делает любой MCP-клиент:
new_part → add_feature (плита, два отверстия, фаска) → evaluate → render_snapshot → export_step.

Ожидаемая геометрия:
  плита 80×40×6                     = 19 200 мм³
  два сквозных отверстия Ø6 (h=10)  = 2 · π·3²·6 ≈ 339.29 мм³
  фаска 2 мм по всем рёбрам         ≈ минус ~1 000 мм³ (точное значение — по OCCT)
"""
import json
import os
import subprocess
import sys

BIN = sys.argv[1] if len(sys.argv) > 1 else os.environ.get(
    "QC_MCP", "/home/kirill/projects/.qc-target2/release/qc-mcp"
)
ROOT = sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "..", "..", "..", "qubite-workspace-demo")


class Mcp:
    def __init__(self, binary, root):
        os.makedirs(root, exist_ok=True)
        self.root = root
        self.p = subprocess.Popen(
            [binary, "--root", root],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, bufsize=1,
        )
        self.n = 0
        self.call("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                 "clientInfo": {"name": "mcp-demo", "version": "1"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def call(self, method, params):
        self.n += 1
        msg = {"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}
        self.p.stdin.write(json.dumps(msg, ensure_ascii=False) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError("qc-mcp закрылся: " + self.p.stderr.read()[-500:])
        return json.loads(line)

    def tool(self, tool_name, **args):
        r = self.call("tools/call", {"name": tool_name, "arguments": args})
        if "error" in r:
            raise RuntimeError(f"{tool_name}: JSON-RPC error {r['error']}")
        res = r["result"]
        if res.get("isError"):
            raise RuntimeError(f"{tool_name}: {json.dumps(res['structuredContent'], ensure_ascii=False)}")
        return res

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=10)


def main():
    m = Mcp(BIN, ROOT)
    try:
        part_id = m.tool("new_part", name="bracket_80x40x6", path="bracket.json")["structuredContent"]["part_id"]
        print("part:", part_id)

        def add(feature):
            sc = m.tool("add_feature", part_id=part_id, feature=feature)["structuredContent"]
            ev = sc["evaluation"]
            vol = ev.get("geometry", {}).get("volume_mm3")
            print(f"  + {feature['type']:<12} → {vol:.2f} мм³" if vol else f"  + {feature['type']}")
            return sc

        add({"type": "box", "name": "plate", "size": [80, 40, 6], "at": [0, 0, 3]})
        add({"type": "cylinder", "name": "hole_l", "radius": 3, "height": 10, "at": [-25, 0, -2], "mode": "cut"})
        add({"type": "cylinder", "name": "hole_r", "radius": 3, "height": 10, "at": [25, 0, -2], "mode": "cut"})
        try:
            add({"type": "chamfer_all", "distance": 2})
        except RuntimeError as e:
            print("  chamfer не прошёл (ожидаемо на тонкой плите?):", e)

        sc = m.tool("evaluate", part_id=part_id)["structuredContent"]
        g = sc["geometry"]
        print(f"evaluate: {g['volume_mm3']:.3f} мм³, bbox {g['size_mm']}")

        png = m.tool("render_snapshot", part_id=part_id, view="iso", width=800, height=600)["structuredContent"]
        print("preview:", png["path"], png["bytes"], "байт")

        step = m.tool("export_step", part_id=part_id, path="bracket.step")["structuredContent"]
        stl = m.tool("export_stl", part_id=part_id, path="bracket.stl", tolerance_mm=0.02)["structuredContent"]
        print("export:", step["path"], step["bytes"], "Б;", stl["path"], stl["bytes"], "Б,", stl["triangles"], "треуг.")

        saved = m.tool("save_part", part_id=part_id)["structuredContent"]
        print("save:", saved["path"], saved["bytes"], "Б")
        print("OK")
    finally:
        m.close()


if __name__ == "__main__":
    main()
