"""窗口硬件夹具：receiver125/glass.gltf、sun127.json 与 ies-profiles/Overhead.ies；需要 Pillow。"""
import subprocess,json,time,itertools,threading
p=subprocess.Popen(["target/release/rayweft-view.exe","--light-rig","target/receiver125/sun127.json","target/receiver125","--mcp","target/receiver125/glass.gltf"],stdin=subprocess.PIPE,stdout=subprocess.PIPE,encoding="utf8")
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
    import base64,io
    from PIL import Image,ImageChops
    for _ in range(180):
        s=call("viewer_snapshot")
        if s["document"] is not None:break
        time.sleep(.1)
    page=call("transform_list");d=page["document"];print("before_rt",not s["rt"],[(n["kind"],n["position"]) for n in page["nodes"]][:6])
    assert any(n["kind"]=="camera" for n in page["nodes"])
    def capture():
        res=rpc("tools/call",dict(name="viewer_screenshot",arguments={"ui":False}))
        return Image.open(io.BytesIO(base64.b64decode(res["content"][0]["data"]))).convert("RGB")
    import pathlib,statistics
    path=str(pathlib.Path("target/ies-profiles/Overhead.ies").resolve())
    def add(pos):return call("ies_add",document=d,path=path,position=pos)
    def move(e,pos):return call("transform_translate",document=d,entity=e,position=pos)
    def row(e):return next(n for n in call("transform_list")["nodes"] if n["entity"]==e)
    a=add([0,3,0]);print("early",a);e=a["entity"];assert row(e)["kind"]=="light"
    early=move(e,[100,3,0]);print("early move",early);assert early["updated"]==1 and row(e)["position"]==[100,3,0]
    def frame():
        for _ in range(120):
            state=call("viewer_snapshot")
            if state["rt"] and state["samples"]>=8:break
            time.sleep(.1)
        assert state["rt"] and state["samples"]>=8,state
        return statistics.mean(capture().convert("L").tobytes())
    dark=frame();print("dark",dark);assert row(e)["position"]==[100,3,0]
    assert move(e,[0,3,0])["updated"]==1;first=frame();print("first bound",first);assert first>dark+1
    move(e,[100,3,0]);frame()
    b=add([0,3,0]);print("late",b);assert b["bound"] and not b["warning"] and b["entity"]!=e
    lit=frame();q=move(b["entity"],[100,3,0]);print("move",q);assert not q["rebuilt"] and q["updated"]==1
    back=frame();call("transform_history",document=d,redo=False);undo=frame();print("luma",dark,lit,back,undo)
    assert lit>dark+1 and undo>back+1
    assert call("entity_tree",document=d)["selected"]==b["entity"]
    print("ies_ok")
    count=len(call("transform_list")["nodes"])
    try:call("ies_add",document=d,path=path+".missing.ies",position=[0,0,0]);raise AssertionError("missing profile accepted")
    except ValueError:pass
    assert len(call("transform_list")["nodes"])==count
finally:
    p.stdin.close()
    try:p.wait(6)
    except subprocess.TimeoutExpired:p.kill();p.wait()
    timer.cancel()
