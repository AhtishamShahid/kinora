import subprocess,os,sys,time,json,urllib.request,urllib.error,socket,uuid,shutil,resource,signal
O,V,UP=sys.argv[1:4]; IN=O+"/in"; WK=O+"/srv"
def port():
    s=socket.socket(); s.bind(("127.0.0.1",0)); p=s.getsockname()[1]; s.close(); return p
class Srv:
    def __init__(s):
        shutil.rmtree(WK,ignore_errors=True)
        for d in ["exports","images","uploads","fonts","templates","pptx-to-html","pptx-to-json"]: os.makedirs(WK+"/appdata/"+d)
        os.makedirs(WK+"/a/b/tmp"); s.p=port(); s.ck=""
        env={"PATH":os.environ["PATH"],"HOME":WK,"TMPDIR":WK+"/a/b/tmp","APP_DATA_DIRECTORY":WK+"/appdata","TEMP_DIRECTORY":WK+"/tmp","USER_CONFIG_PATH":WK+"/appdata/userConfig.json","KINORA_LISTEN":f"127.0.0.1:{s.p}","NEXT_PUBLIC_URL":f"http://127.0.0.1:{s.p}","DISABLE_ANONYMOUS_TRACKING":"true","MEM0_ENABLED":"false","KINORA_TEMPLATES_DIR":UP+"/templates","KINORA_STATIC_DIR":UP+"/servers/fastapi/static","KINORA_NEXTJS_PUBLIC_DIR":UP+"/servers/nextjs/public","PARITY_EXT_BASE":"http://127.0.0.1:9/_ext","PARITY_EXT_HOSTS":"fonts.googleapis.com,api.presenton.ai,api.github.com","KINORA_ICON_STORE":V+"/docs/crates/kinora-server/data/icons/icons-vectorstore.bin"}
        os.makedirs(WK+"/tmp",exist_ok=True)
        s.log=open(WK+"/log","w"); lim=lambda:(resource.setrlimit(resource.RLIMIT_AS,(6<<30,6<<30)),resource.setrlimit(resource.RLIMIT_CORE,(0,0)))
        s.pr=subprocess.Popen([V+"/bin/kinora"],env=env,cwd=WK,stdout=s.log,stderr=s.log,preexec_fn=lim)
        for _ in range(200):
            try: urllib.request.urlopen(s.u("/api/v1/auth/status")); break
            except urllib.error.HTTPError: break
            except Exception:
                if s.pr.poll() is not None: raise SystemExit(open(WK+"/log").read()[-2000:])
                time.sleep(.1)
    def u(s,x): return f"http://127.0.0.1:{s.p}{x}"
    def req(s,path,js=None,files=None,auth=True,to=25):
        h={}
        if auth and s.ck: h["cookie"]=s.ck
        if files is not None:
            b=uuid.uuid4().hex; body=b""
            for n,fn,d in files: body+=f'--{b}\r\nContent-Disposition: form-data; name="{n}"; filename="{fn}"\r\nContent-Type: application/octet-stream\r\n\r\n'.encode()+d+b"\r\n"
            body+=f"--{b}--\r\n".encode(); h["content-type"]="multipart/form-data; boundary="+b
        else: body=json.dumps(js).encode(); h["content-type"]="application/json"
        try: r=urllib.request.urlopen(urllib.request.Request(s.u(path),body,h),timeout=to); cs=[c for c in (r.headers.get_all("set-cookie") or []) if c.startswith("kinora_session=")]; s.ck=cs[-1].split(";")[0] if cs else s.ck; return r.status,r.read().decode()
        except urllib.error.HTTPError as e: return e.code,e.read().decode()[:200]
        except Exception as e: return "NO ANSWER",repr(e)[:90]
    def stop(s):
        if s.pr.poll() is None: s.pr.terminate(); s.pr.wait(10)
def dead(s): time.sleep(.5); c=s.pr.poll(); return f"server {'DEAD code '+str(c) if c is not None else 'alive'}"
def rd(n): return open(IN+"/"+n,"rb").read()
def fresh():
    s=Srv(); r=s.req("/api/v1/auth/setup",{"username":"admin","password":"admin-password-1"}); 
    if r[0]!=200: print("setup",r)
    r=s.req("/api/v1/auth/login",{"username":"admin","password":"admin-password-1"})
    if not s.ck: print("login",r)
    return s
s=fresh()
try:
    print("unauth upload",s.req("/api/v1/ppt/files/upload",files=[("files","a.docx",b"x")],auth=False)); print("unauth fonts/check",s.req("/api/v1/ppt/fonts/check",files=[("pptx_file","a.pptx",b"x")],auth=False)[0])
    for what in sys.argv[4:]:
        op,f,*nm=what.split(":"); nm=nm[0] if nm else f
        if s.pr.poll() is not None: s=fresh()
        if op=="doc":
            c,b=s.req("/api/v1/ppt/files/upload",files=[("files",nm,rd(f))]); r=s.req("/api/v1/ppt/files/decompose",{"file_paths":json.loads(b)}) if c==200 else (c,b)
        elif op=="fonts": r=s.req("/api/v1/ppt/fonts/check",files=[("pptx_file",nm,rd(f))])
        elif op=="prev": r=s.req("/api/v1/ppt/template/fonts-upload-and-slides-preview",files=[("pptx_file",nm,rd(f))])
        print(op,f,"->",r[0],r[1][:160].replace("\n"," "),"|",dead(s)); 
        l=open(WK+"/log").read(); print("   log:",[x[-170:] for x in l.splitlines() if "overflow" in x or "allocation" in x or "panicked" in x][-2:])
    for r,d,fs in os.walk(WK):
        for x in fs:
            if "SLIP" in x: print("WROTE",os.path.join(r,x))
finally: s.stop()
