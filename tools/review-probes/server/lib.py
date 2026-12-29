import os,subprocess,socket,time,json,http.client,threading,shutil,sys,sqlite3,struct,zlib,signal
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
O=os.path.dirname(os.path.abspath(__file__)); S='/tmp/claude-0/s/791557286697/scratchpad'
BIN=S+'/val/bin/kinora'; UP=S+'/src'; REPO=S+'/val/server'
def port():
    s=socket.socket(); s.bind(('127.0.0.1',0)); p=s.getsockname()[1]; s.close(); return p
class Srv:
    def __init__(s,name,env={},fresh=True,vlimit=None):
        s.d=O+'/run/'+name; s.name=name
        if fresh: shutil.rmtree(s.d,ignore_errors=True)
        s.data=s.d+'/appdata'; os.makedirs(s.data,exist_ok=True); os.makedirs(s.d+'/tmp',exist_ok=True)
        s.port=port()
        e={k:os.environ[k] for k in('PATH','HOME','LANG') if k in os.environ}
        e.update(APP_DATA_DIRECTORY=s.data,TEMP_DIRECTORY=s.d+'/tmp',USER_CONFIG_PATH=s.data+'/userConfig.json',KINORA_LISTEN=f'127.0.0.1:{s.port}',
          MEM0_ENABLED='false',DISABLE_ANONYMOUS_TRACKING='true',KINORA_TEMPLATES_DIR=UP+'/templates',KINORA_STATIC_DIR=UP+'/servers/fastapi/static',
          KINORA_NEXTJS_PUBLIC_DIR=UP+'/servers/nextjs/public',KINORA_ICON_STORE=REPO+'/crates/kinora-server/data/icons/icons-vectorstore.bin',
          KINORA_FASTEMBED_ICON_CACHE_DIR=UP+'/servers/fastapi/fastembed_cache',KINORA_COMMUNITY_API_URL='http://127.0.0.1:9/')
        e.update(env); s.log=s.d+'/server.log'
        cmd=[BIN]
        if vlimit: cmd=['bash','-c',f'ulimit -v {vlimit}; exec {BIN}']
        s.p=subprocess.Popen(cmd,env=e,cwd=s.d,stdout=open(s.log,'a'),stderr=subprocess.STDOUT)
    def wait(s,t=40):
        end=time.time()+t
        while time.time()<end:
            if s.p.poll() is not None: return False
            try:
                if s.req('GET','/api/v1/auth/status')[0]<500: return True
            except OSError: pass
            time.sleep(.1)
        return False
    def req(s,m,path,body=None,cookie=None,headers={},timeout=60,raw=False):
        c=http.client.HTTPConnection('127.0.0.1',s.port,timeout=timeout)
        h=dict(headers)
        if cookie: h['Cookie']=cookie
        if body is not None and not isinstance(body,(bytes,str)):
            body=json.dumps(body); h.setdefault('Content-Type','application/json')
        c.request(m,path,body,h); r=c.getresponse(); d=r.read(); s.last=r
        if raw: return r.status,d
        try: d=json.loads(d)
        except Exception: d=d.decode('utf8','replace')
        return r.status,d
    def login(s,u,p):
        st,d=s.req('POST','/api/v1/auth/login',{'username':u,'password':p})
        ck=s.last.getheader('set-cookie'); return ck.split(';')[0] if st==200 else (st,d)
    def setup(s):
        s.req('POST','/api/v1/auth/setup',{'username':'admin','password':'admin-password-1'}); return s.login('admin','admin-password-1')
    def rss(s):
        for l in open(f'/proc/{s.p.pid}/status'):
            if l.startswith('VmRSS'): return int(l.split()[1])//1024
    def stop(s):
        s.p.terminate()
        try: s.p.wait(8)
        except Exception: s.p.kill(); s.p.wait()
def png(w,h,rgb):
    raw=b''.join(b'\0'+bytes(rgb)*w for _ in range(h))
    ch=lambda t,d: struct.pack('>I',len(d))+t+d+struct.pack('>I',zlib.crc32(t+d))
    return b'\x89PNG\r\n\x1a\n'+ch(b'IHDR',struct.pack('>IIBBBBB',w,h,8,2,0,0,0))+ch(b'IDAT',zlib.compress(raw))+ch(b'IEND',b'')
def listener(fn,host='127.0.0.1'):
    log=[]
    class H(BaseHTTPRequestHandler):
        def log_message(s,*a): pass
        def do(s):
            n=int(s.headers.get('content-length') or 0); b=s.rfile.read(n) if n else b''
            log.append((s.command,s.path,dict(s.headers),b)); 
            try: st,h,body=fn(s,b)
            except Exception as e: st,h,body=500,{},str(e).encode()
            try:
                s.send_response(st)
                for k,v in h.items(): s.send_header(k,v)
                s.send_header('Content-Length',str(len(body))); s.end_headers(); s.wfile.write(body)
            except OSError: pass
        do_GET=do_POST=do_PUT=do
    v=ThreadingHTTPServer((host,0),H); v.daemon_threads=True; threading.Thread(target=v.serve_forever,daemon=True).start()
    return v.server_address[1],log
def smart(s,ck,html,title='t'):
    st,p=s.req('POST','/api/v1/ppt/presentation/create',{'content':'x','n_slides':1,'generation_mode':'smart'},ck)
    assert st==200,(st,p)
    st,d=s.req('PATCH','/api/v1/ppt/presentation/update',{'id':p['id'],'title':title,'slides':[{'layout_group':'smart-html','layout':'smart-html','index':0,'content':{'title':'t'},'html_content':html}]},ck)
    assert st==200,(st,d); return p['id'],d
SEC='<section data-slide-type="content" class="relative h-[720px] w-[1280px] overflow-hidden bg-white" style="position:relative;width:1280px;height:720px">%s</section>'
