"""通过 stdio 驱动真实窗口。只读取 MCP 帧，不接管系统鼠标键盘。"""

import base64
import io
import itertools
import json
import subprocess
import threading
import time

from PIL import Image


class Viewer:
    def __init__(self, *args, exe="target/release/rayweft-view.exe", timeout=120, startup=()):
        self.args = [exe, *startup, "--mcp", *args]
        self.timeout = timeout
        self.seq = itertools.count(1)

    def __enter__(self):
        self.p = subprocess.Popen(
            self.args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf8"
        )
        self.timer = threading.Timer(self.timeout, self.p.kill)
        self.timer.start()
        try:
            self.rpc("initialize", protocolVersion="2025-03-26", capabilities={},
                     clientInfo={"name": "smoke", "version": "1"})
            self.send({"method": "notifications/initialized"})
            return self
        except BaseException:
            self.close()
            raise

    def __exit__(self, *_):
        self.close()

    def close(self):
        self.timer.cancel()
        try:
            self.p.stdin.close()
            self.p.wait(8)
        except (BrokenPipeError, subprocess.TimeoutExpired):
            self.p.kill()
            self.p.wait()
        finally:
            self.p.stdout.close()

    def send(self, message):
        print(json.dumps({"jsonrpc": "2.0", **message}), file=self.p.stdin, flush=True)

    def rpc(self, method, **params):
        i = next(self.seq)
        self.send(dict(id=i, method=method, params=params))
        for line in self.p.stdout:
            if not line.startswith("{"):
                continue
            reply = json.loads(line)
            if reply.get("id") == i:
                if "error" in reply:
                    raise RuntimeError(reply["error"])
                return reply["result"]
        raise RuntimeError("窗口退出或运行超时")

    # 工具名只走位置参数；name 留给 render_frame 等命令自己的业务字段。
    def tool(self, name, /, **args):
        out = self.rpc("tools/call", name=name, arguments=args)
        if out.get("isError"):
            raise ValueError(out["content"])
        return out["content"][0]

    def call(self, name, /, **args):
        return json.loads(self.tool(name, **args)["text"])

    def capture(self):
        data = self.tool("viewer_screenshot", ui=False)["data"]
        return Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")

    def wait(self, test, timeout=45):
        end = time.monotonic() + timeout
        while True:
            state = self.call("viewer_snapshot")
            if test(state):
                return state
            if time.monotonic() >= end:
                raise TimeoutError(state)
            time.sleep(0.1)

    def frame(self, samples=16):
        self.wait(lambda s: s["rt"] and s["samples"] >= samples)
        return self.capture()
