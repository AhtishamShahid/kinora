from lib import *
N=int(os.environ.get("N","16"))
import concurrent.futures as cf, unicodedata
s=Srv('auth',vlimit=4000000); 
try:
    print('up',s.wait()); ck=s.setup(); print('admin',ck[:30] if isinstance(ck,str) else ck)
    # 17
    print('17 rss before',s.rss()); peak=[0]; stop=[0]
    def mon():
        while not stop[0]:
            peak[0]=max(peak[0],s.rss() or 0); time.sleep(.01)
    threading.Thread(target=mon,daemon=True).start()
    t=time.time()
    with cf.ThreadPoolExecutor(N) as ex:
        r=list(ex.map(lambda i:s.req('POST','/api/v1/auth/login',{'username':'nobody%d'%i,'password':'wrong-password'},timeout=110)[0],range(N)))
    stop[0]=1; print('17 %d concurrent unknown users: statuses'%N,set(r),'peak rss MB',peak[0],'secs',round(time.time()-t,1))
    # 28
    for n in ['Éva','ÉVA','éva','straße','Bob']:
        st,d=s.req('POST','/api/v1/admin/users',{'username':n,'password':'user-password-1'},ck)
        l=s.login(n,'user-password-1'); print('28 create',n,st,'login',l if not isinstance(l,str) else 'OK')
    # duplicates bypass
    st,us=s.req('GET','/api/v1/admin/users',cookie=ck); print('28 users',[u['username'] for u in us])
    # 25
    uid=[u for u in us if u['username']=='Bob'][0]['id']
    st,k=s.req('POST','/api/v1/admin/api-keys',{'user_id':uid},ck); tok=k['token']; old=tok.replace('sk-kinora-','sk-presenton-')
    init={'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2025-03-26','capabilities':{},'clientInfo':{'name':'x','version':'1'}}}
    for lab,t_ in(('new',tok),('old',old)):
        a=s.req('GET','/api/v1/ppt/presentation/all',headers={'Authorization':'Bearer '+t_})[0]
        b=s.req('POST','/mcp',init,headers={'Authorization':'Bearer '+t_,'Accept':'application/json, text/event-stream'})
        print('25',lab,'REST',a,'MCP',b[0],str(b[1])[:120])
    # 18 with auth on
    st,cfg=s.req('GET','/api/user-config',cookie=ck); print('18 user-config admin',st)
    s.req('PUT','/api/v1/admin/provider-settings',{'LLM':'openai','OPENAI_API_KEY':'sk-fake-SECRET'},ck)
    bob=s.login('Bob','user-password-1')
    print('18 admin sees key',s.req('GET','/api/user-config',cookie=ck)[1].get('OPENAI_API_KEY'),'| user sees',s.req('GET','/api/user-config',cookie=bob)[1])
    st,d=s.req('POST','/api/v1/webhook/subscribe',json.dumps({'url':'http://x.invalid','event':'presentation.generation.completed'}),ck,{'Origin':'https://evil.example','Host':'evil.example','Sec-Fetch-Site':'cross-site'})
    print('18 auth on, foreign origin+cookie, no content-type:',st,d)
    s.login('admin','admin-password-1'); print('cookie attrs', s.last.getheader('set-cookie').split(';')[1:])
finally: s.stop()
# 28 lockout
s=Srv('lock')
try:
    s.wait(); print('28 first admin setup',s.req('POST','/api/v1/auth/setup',{'username':'Éva','password':'admin-password-1'}))
    print('28 login',s.login('Éva','admin-password-1'),s.login('éva','admin-password-1'),'setup again',s.req('POST','/api/v1/auth/setup',{'username':'admin','password':'admin-password-1'}))
finally: s.stop()
# 18 no auth
s=Srv('noauth',{'DISABLE_AUTH':'true'})
try:
    s.wait(); s.req('PUT','/api/v1/admin/provider-settings',{'LLM':'openai','OPENAI_API_KEY':'sk-fake-SECRET'})
    st,d=s.req('GET','/api/user-config',headers={'Host':'rebind.evil.example:5000','Origin':'http://rebind.evil.example:5000'}); print('18 DISABLE_AUTH rebinding',st,d.get('OPENAI_API_KEY'))
    b=json.dumps({'url':'http://x.invalid','event':'presentation.generation.completed'})
    for h in ({'Origin':'https://evil.example'},{'Origin':'https://evil.example','Content-Type':'text/plain'}):
        st,d=s.req('POST','/api/v1/webhook/subscribe',b,headers=h); print('18 csrf',h,st,str(d)[:90],'ACAO',s.last.getheader('access-control-allow-origin'))
finally: s.stop()
