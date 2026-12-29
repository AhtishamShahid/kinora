from lib import *
import concurrent.futures as cf
def peak_of(s,f):
    peak=[0]; stop=[0]
    def mon():
        while not stop[0]: peak[0]=max(peak[0],s.rss() or 0); time.sleep(.005)
    t=threading.Thread(target=mon); t.start(); t0=time.time(); r=f(); stop[0]=1; t.join(); return r,peak[0],round(time.time()-t0,1)
s=Srv('a')
try:
    s.wait(); ck=s.setup(); print('idle MB',s.rss())
    def many(f):
        def go():
            with cf.ThreadPoolExecutor(16) as ex: return set(ex.map(f,range(16)))
        return peak_of(s,go)
    print('16 logins',many(lambda i:s.req('POST','/api/v1/auth/login',{'username':'nobody%d'%i,'password':'wrong-password'})[0]))
    uid=s.req('GET','/api/v1/admin/users',cookie=ck)[1][0]['id']
    tok=s.req('POST','/api/v1/admin/api-keys',{'user_id':uid},ck)[1]['token']
    print('16 api key',many(lambda i:s.req('GET','/api/v1/ppt/presentation/all',headers={'Authorization':'Bearer '+tok})[0]))
    big=b'{"username":['+b'[],'*(6_600_000)+b'[]]}'
    def b(path,c=None):
        def f():
            try: return s.req('POST',path,big,c,{'Content-Type':'application/json'})[0]
            except OSError as e: return 'closed: '+type(e).__name__
        return f
    for p in ('/api/v1/auth/login','/api/user-config'): print('20 MB to',p,peak_of(s,b(p)))
    print('20 MB signed in',peak_of(s,b('/api/v1/ppt/presentation/create',ck)))
finally: s.stop()
s=Srv('b',{'DISABLE_AUTH':'true','KINORA_ALLOWED_HOSTS':'kinora.lan, deck.lan'})
try:
    s.wait()
    for h in ('rebind.evil.example:5000','kinora.lan','deck.lan:5050','127.0.0.1:1'): print(h,s.req('GET','/api/user-config',headers={'Host':h})[0])
    for h in ({'Origin':'https://evil.example'},{'Origin':'https://evil.example','Content-Type':'text/plain'}): print(h,s.req('POST','/api/v1/webhook/subscribe','{}',headers=h))
finally: s.stop()
