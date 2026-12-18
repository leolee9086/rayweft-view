"""从仓库根目录运行：python tools/check_native_panels.py 场景.gltf（中心需有可选几何）。"""
import argparse
args = argparse.ArgumentParser(description=__doc__)
args.add_argument("model")
args.add_argument("--exe", default="target/release/rayweft-view.exe")
options = args.parse_args()
import subprocess,json,time,itertools,threading
p=subprocess.Popen([options.exe,"--mcp",options.model],stdin=subprocess.PIPE,stdout=subprocess.PIPE,encoding="utf8")
timer=threading.Timer(100,p.kill);timer.start()
seq=itertools.count(1)
def rpc(method,params):
    i=next(seq); print(json.dumps(dict(jsonrpc="2.0",id=i,method=method,params=params)),file=p.stdin,flush=True)
    for line in p.stdout:
        if not line.startswith("{"):continue
        o=json.loads(line)
        if o.get("id")==i:
            assert "result" in o,o; return o["result"]
    raise RuntimeError("closed")
def call(name,**args):
    out=rpc("tools/call",dict(name=name,arguments=args))
    if out.get("isError"):raise ValueError(out)
    return json.loads(out["content"][0]["text"])
try:
    rpc("initialize",dict(protocolVersion="2025-03-26",capabilities={},clientInfo=dict(name="smoke",version="1")))
    print(json.dumps(dict(jsonrpc="2.0",method="notifications/initialized")),file=p.stdin,flush=True)
    for _ in range(140):
        s=call("viewer_snapshot")
        if s["rt"]:break
        time.sleep(.15)
    def panels(**kw):return {p["key"]:p for p in call("viewer_panels",**kw)}
    keys = list(panels())
    print("registered", keys)
    assert sorted(keys) == ["browser", "environment", "material", "photo", "plugins", "properties", "shortcuts", "tools", "tree"]
    for k in keys:panels(key=k,open=True)
    for _ in range(70):
        w=panels()
        if all(p["open"] and p["frames"] for p in w.values()):break
        time.sleep(.1)
    print("frames",{k:p["frames"] for k,p in w.items()});assert all(p["open"] and p["frames"] for p in w.values())
    time.sleep(.7);a=panels();time.sleep(.7);b=panels();print("idle",{k:b[k]["frames"]-a[k]["frames"] for k in keys});assert all(b[k]["frames"]==a[k]["frames"] for k in keys)
    panels(key="properties",open=False);time.sleep(.3);w=panels();assert all(w[k]["open"]==(k!="properties") for k in keys),w
    x,y=s["size"];call("transform_pick",document=s["document"],pixel=[x/2,y/2],select=True);time.sleep(.4);w=panels();assert w["properties"]["open"] and w["properties"]["frames"],w
    for k in keys:panels(key=k,open=False)
    time.sleep(.4);assert not any(p["open"] for p in panels().values());print("close_reopen_ok")
finally:
    p.stdin.close()
    try:p.wait(6)
    except subprocess.TimeoutExpired:p.kill();p.wait()
    timer.cancel()
