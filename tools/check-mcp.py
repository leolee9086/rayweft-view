"""真实 stdio 客户端。使用单材质花瓶，前台鼠标完全不参与。"""

import base64
import json
import subprocess
import sys
import time
from pathlib import Path

exe, model, out = map(Path, sys.argv[1:])
proc = subprocess.Popen(
    [exe.resolve(), "--mcp", model.resolve()],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
)
seq = 0


def request(method, params, notify=False):
    global seq
    seq += 1
    msg = dict(jsonrpc="2.0", method=method, params=params)
    if not notify:
        msg["id"] = seq
    proc.stdin.write(json.dumps(msg).encode() + b"\n")
    proc.stdin.flush()
    if notify:
        return
    while True:
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError("MCP 意外结束")
        reply = json.loads(line)
        if reply.get("id") == seq:
            assert "error" not in reply, reply
            return reply["result"]


def call(name, **args):
    r = request("tools/call", dict(name=name, arguments=args))
    assert not r.get("isError"), r
    first = r["content"][0]
    if first["type"] == "image":
        return base64.b64decode(first["data"], validate=True)
    return json.loads(first["text"])


try:
    info = request(
        "initialize",
        dict(
            protocolVersion="2025-11-25",
            capabilities={},
            clientInfo=dict(name="rayweft-check", version="1"),
        ),
    )
    print(info["protocolVersion"], flush=True)
    request("notifications/initialized", {}, True)
    names = [t["name"] for t in request("tools/list", {})["tools"]]
    print(names, flush=True)
    deadline = time.monotonic() + 180
    while True:
        state = call("viewer_snapshot")
        if state["rt"] and state["samples"] >= 2:
            break
        assert time.monotonic() < deadline, state
        time.sleep(0.5)
    w, h = state["size"]
    print(state, flush=True)
    call("material_panel", open=True, picking=True)
    pos = dict(x=w // 2, y=h * 3 // 5)
    call("material_pointer", **pos, sample=False)
    data = call("viewer_screenshot", ui=True)
    assert data.startswith(b"\x89PNG")
    out.with_suffix(".png").write_bytes(data)
    assert call("material_pointer", x=5, y=h - 5, sample=True)["picking"]
    selected = call("material_pointer", **pos, sample=True)
    assert selected["picking"] and selected["selected"] == selected["target"] == 0, selected
    call("material_panel", open=True, picking=False)
    layer = call("material_list")
    call(
        "material_emission",
        document=layer["document"],
        index=0,
        color=[1, 0.04, 0.01],
        intensity=5,
    )
    # 事件循环屏障：材质服务返回 queued，不代表渲染线程已提交。
    assert not call("viewer_snapshot")["panel"]["picking"]
    assert call("material_list")["items"][0]["settings"]["intensity"] == 5
    out.with_suffix(".lit.png").write_bytes(call("viewer_screenshot", ui=True))
    assert call("viewer_screenshot", ui=False) != data
    print("MCP capture, pick and emission OK", flush=True)
finally:
    proc.stdin.close()
    try:
        assert proc.wait(timeout=30) == 0
    except subprocess.TimeoutExpired:
        proc.terminate()
        raise
