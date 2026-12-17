"""从仓库根目录运行：python tools/check_raster_edit.py 模型.gltf。需要 Pillow 和中心可拾取的直读模型。"""
import sys
import subprocess,json,time,itertools,threading
p=subprocess.Popen(["target/release/rayweft-view.exe","--mcp",sys.argv[1]],stdin=subprocess.PIPE,stdout=subprocess.PIPE,encoding="utf8")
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
    assert not call("viewer_render_mode",document=d,rt=False)["rt"]
    def capture():
        res=rpc("tools/call",dict(name="viewer_screenshot",arguments={"ui":False}))
        return Image.open(io.BytesIO(base64.b64decode(res["content"][0]["data"]))).convert("RGB")
    x,y=s["size"];hit=call("transform_pick",document=d,pixel=[x/2,y/2],select=True);print(hit);assert hit["hit"]["editable"]
    eid=hit["hit"]["entity"];n=next(t for t in page["nodes"] if t["entity"]==eid)
    a=capture();pos=n["position"][:];pos[0]+=1.5
    print(call("transform_translate",document=d,entity=eid,position=pos));b=capture()
    diff=ImageChops.difference(a,b);print("changed",diff.getbbox(),"pixels",sum(v>0 for v in diff.convert("L").tobytes()));assert diff.getbbox()
    assert not call("viewer_snapshot")["rt"]
    print(call("transform_history",document=d,redo=False));z=capture();assert not ImageChops.difference(a,z).getbbox();print("undo_exact")
    print(call("transform_history",document=d,redo=True));assert not ImageChops.difference(b,capture()).getbbox();print("redo_exact")
    print(call("viewer_snapshot"))
    for _ in range(160):
        s=call("viewer_snapshot")
        if s["raster_only"]:break
        time.sleep(.25)
    print("late",s);assert s["raster_only"] and not s["rt"] and not ImageChops.difference(b,capture()).getbbox()
    if s["raster_only"]:
        try:call("viewer_render_mode",document=d,rt=True);raise AssertionError("stale RT")
        except ValueError as e:print("blocked",e)
        call("transform_history",document=d,redo=False)
    assert call("viewer_render_mode",document=d,rt=True)["rt"];print("resume_ok")
finally:
    p.stdin.close()
    try:p.wait(6)
    except subprocess.TimeoutExpired:p.kill();p.wait()
    timer.cancel()
