"""Windows + GPU: drive two hidden Rust test windows through the production MCP bridge.
Run in the repository root with the same CARGO_TARGET_DIR as the release build:
python tools/check_collaboration.py [path/to/rayweft-view.exe]
"""

import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from viewer_client import Viewer


def fixture():
    result = subprocess.check_output([
        "cargo", "test", "--release", "--locked", "--offline", "--bin", "rayweft-view",
        "--no-run", "--message-format=json",
    ], encoding="utf8")
    return next(item["executable"] for item in map(json.loads, result.splitlines())
                if item.get("executable") and item["profile"]["test"])


def wait_for(read, condition, timeout=60):
    deadline = time.monotonic() + timeout
    while True:
        value = read()
        if condition(value):
            return value
        if time.monotonic() >= deadline:
            raise TimeoutError(value)
        time.sleep(0.05)


class Window:
    def __init__(self, exe):
        self.exe = exe

    def __enter__(self):
        self.p = subprocess.Popen([self.exe, "--ignored", "--nocapture",
                                   "collaboration_window_fixture"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, encoding="utf8", errors="replace")
        self.timer = threading.Timer(180, self.p.kill)
        self.timer.start()
        return self

    def __exit__(self, *exc):
        try:
            self.p.stdin.close()
            self.p.wait(20)
        except (BrokenPipeError, subprocess.TimeoutExpired):
            self.p.kill()
            self.p.wait()
        finally:
            self.timer.cancel()
            self.p.stdout.close()
        if not exc[0] and self.p.returncode:
            raise RuntimeError(f"fixture exited with {self.p.returncode}")

    def human(self, operation="status"):
        print(operation, file=self.p.stdin, flush=True)
        for line in self.p.stdout:
            if os.getenv("RAYWEFT_FIXTURE_LOG") and "FIXTURE " not in line:
                print(line.rstrip(), flush=True)
            if "FIXTURE " in line:
                status = json.loads(line.split("FIXTURE ", 1)[1])
                if status.get("error"):
                    raise RuntimeError(status)
                return status
        raise RuntimeError(f"fixture stopped during {operation}")

    def wait(self, **state):
        return wait_for(self.human, lambda s: all(s.get(k) == v for k, v in state.items()))


class Attach(Viewer):
    def __init__(self, exe, instance):
        super().__init__(exe=exe, timeout=160)
        self.args = [exe, "--mcp-attach", instance]

    def status(self):
        return self.call("collab_status")

    def node(self, entity):
        return self.call("collab_nodes", handles=[entity])["nodes"][0]

    def roots(self):
        return self.call("collab_list")["nodes"]

    def intensity(self, entity):
        return self.node(entity)["light"]["values"]["intensity"]


def expect(reply, status):
    assert reply["status"] == status, reply
    return reply


def exercise(exe, test, root):
    def instances():
        return json.loads(subprocess.check_output([exe, "--mcp-list"], timeout=15, encoding="utf8"))

    with Window(test) as a, Window(test) as b:
        for window in (a, b):
            assert not window.wait(ready=True)["enabled"]
        assert not instances()
        first = a.human("enable")["instance"]
        second = b.human("enable")["instance"]
        rows = instances()
        assert first != second and {r["instance"] for r in rows} == {first, second}, rows
        assert all(not r["attached"] and r["document"] == "clip-twins.usda" for r in rows), rows
        print("discovery: disabled by default, two isolated windows on one model", flush=True)
        with Attach(exe, first) as ai, Attach(exe, second) as other:
            names = {x["name"] for x in ai.rpc("tools/list")["tools"]}
            assert "collab_light" in names and all(x.startswith("collab_") for x in names), names
            assert all(r["attached"] for r in instances())
            # 启动灯组在光追场景建好后才绑定，不能把光栅首帧误当作灯已就绪。
            def has_lamp(rows):
                return any(x["name"] == "lamp" for x in rows)
            if os.getenv("RAYWEFT_FIXTURE_LOG"):
                print("initial:", ai.roots(), other.roots(), flush=True)
            nodes = wait_for(ai.roots, has_lamp, timeout=35)
            peers = wait_for(other.roots, has_lamp, timeout=120)
            lamp = next(x["entity"] for x in nodes if x["name"] == "lamp")
            peer = next(x["entity"] for x in peers if x["name"] == "lamp")
            other_id = next(x["entity"] for x in nodes if x["name"] == "Model")
            assert ai.intensity(lamp) == other.intensity(peer) == 20
            version = ai.status()["expect"]
            a.human("select " + other_id)
            old_camera = a.human()["camera"]
            camera = a.human("rotate")["camera"]
            assert camera != old_camera
            edit = dict(request="brightness", expect=version, entity=lamp,
                        edit={"action": "set", "intensity": 35.0})
            expect(other.call("collab_light", **edit), "conflict")
            receipt = expect(ai.call("collab_light", **edit), "committed")
            assert receipt["after"]["commit"] > receipt["before"]["commit"]
            assert expect(ai.call("collab_light", **edit), "committed")["duplicate"]
            assert ai.intensity(lamp) == 35 and other.intensity(peer) == 20
            assert ai.status()["selection"]["primary"] == other_id and a.human()["camera"] == camera
            rename = dict(request="stale", expect=version, entity=lamp, name="stale")
            expect(ai.call("collab_rename", **rename), "conflict")
            rename.update(request="drag", expect=ai.status()["expect"])
            a.human("begin " + lamp)
            assert ai.status()["preview"]
            expect(ai.call("collab_rename", **rename), "busy")
            a.human("cancel")
            assert ai.node(lamp)["name"] == "lamp"
            print("edit: camera, selection, cross-window rejection, deduplication and busy OK", flush=True)
            # 隐藏父组后先预检继承变化。未确认、用旧版本确认都不能移动灯具。
            a.human("hide " + other_id)
            assert ai.status()["selection"]["primary"] == other_id, ("hide", ai.status()["selection"], other_id)
            move = dict(request="move", expect=ai.status()["expect"], entities=[lamp],
                        target={"at": "inside", "entity": other_id})
            preview = expect(ai.call("collab_move", **move), "conflict")
            assert preview["affected_states"][0]["hidden"] == 1, preview
            assert lamp in {n["entity"] for n in ai.roots()}
            expect(ai.call("collab_move", accept_display=preview["accept_display"] + 1, **move), "conflict")
            move["accept_display"] = preview["accept_display"]
            expect(ai.call("collab_move", **move), "committed")
            assert ai.status()["selection"]["primary"] == other_id, ("into", ai.status()["selection"], other_id)
            assert lamp not in {n["entity"] for n in ai.roots()}
            assert ai.intensity(lamp) == 35 and other.intensity(peer) == 20
            a.human("show " + other_id)
            expect(ai.call("collab_move", request="unparent", expect=ai.status()["expect"],
                           entities=[lamp], target={"at": "root"}), "committed")
            assert ai.status()["selection"]["primary"] == other_id, ("unparent", ai.status()["selection"], other_id)
            grouped = expect(ai.call("collab_group", request="group", expect=ai.status()["expect"],
                                     entities=[lamp, other_id], name="双窗组"), "committed")
            group_id = grouped["result"]["entity"]
            assert group_id in {n["entity"] for n in ai.roots()}
            assert ai.status()["selection"]["primary"] == other_id, ("group", ai.status()["selection"], other_id, group_id)
            expect(ai.call("collab_move", request="ungroup", expect=ai.status()["expect"],
                           entities=[lamp, other_id], target={"at": "root"}), "committed")
            assert {lamp, other_id} <= {n["entity"] for n in ai.roots()}
            assert not any(n["name"] == "双窗组" for n in other.roots())
            assert ai.status()["selection"]["primary"] == other_id
            print("organize: inherited visibility preview, stale rejection and selection preserved OK", flush=True)
            with ThreadPoolExecutor(1) as pool:
                for request, action, status in [(
                        "refuse", "reject refuse", "rejected"), (
                        "selection", "select " + lamp, "conflict")]:
                    pending = pool.submit(ai.call, "collab_delete", request=request,
                                          entities=[lamp], expect=ai.status()["expect"])
                    a.wait(pending=request)
                    a.human(action)
                    expect(pending.result(10), status)
                    assert ai.intensity(lamp) == 35
                pending = pool.submit(ai.call, "collab_delete", request="unplug",
                                      entities=[lamp], expect=ai.status()["expect"])
                a.wait(pending="unplug")
                a.human("disconnect")
                try:
                    expect(pending.result(10), "cancelled")
                except RuntimeError:
                    pass  # The bridge may see EOF before the cancellation receipt.
            a.wait(attached=False, pending=None)
            assert other.intensity(peer) == 20
        a.human("rotate")
        a.human("save")
        assert (root / "after.usdz").stat().st_size > 0
        print("approvals: rejected, stale selection, disconnect and local save OK", flush=True)
        with Attach(exe, first) as ai:
            expect(ai.call("collab_result", request="unplug"), "cancelled")
            assert ai.intensity(lamp) == 35
            assert expect(ai.call("collab_light", **edit), "committed")["duplicate"]
            deletion = dict(request="accept", entities=[lamp], expect=ai.status()["expect"])
            with ThreadPoolExecutor(1) as pool:
                pending = pool.submit(ai.call, "collab_delete", **deletion)
                a.wait(pending="accept")
                a.human("accept accept")
                expect(pending.result(10), "committed")
            assert expect(ai.call("collab_delete", **deletion), "committed")["duplicate"]
            assert lamp not in {n["entity"] for n in ai.roots()}
            rename.update(request="previous-model", expect=ai.status()["expect"], entity=other_id)
            a.human("reload")
            a.wait(ready=True)
            new_version = ai.status()["expect"]
            assert new_version["generation"] != rename["expect"]["generation"]
            expect(ai.call("collab_rename", **rename), "conflict")
        a.wait(attached=False)
        a.human("disable")
        b.human("disable")
        assert not instances()
        print("reconnect: approved once, replay and stale document rejection OK", flush=True)


if __name__ == "__main__":
    binary = (Path(sys.argv[1]) if len(sys.argv) > 1 else
              Path(os.getenv("CARGO_TARGET_DIR", "target")) / "release/rayweft-view.exe")
    test_binary = os.getenv("RAYWEFT_TEST_BINARY") or fixture()
    with tempfile.TemporaryDirectory(prefix="collab-") as temp:
        folder = Path(temp)
        os.environ.update(RAYWEFT_COLLAB_HOME=temp, RAYWEFT_NO_SHM="1")
        lights = {"graph": [{"type": "PointLight", "name": "lamp",
                             "intensity": 20.0, "translation": [0, 0, 1]}]}
        (folder / "lights.json").write_text(json.dumps(lights), encoding="utf8")
        exercise(binary.resolve(strict=True), test_binary, folder)
