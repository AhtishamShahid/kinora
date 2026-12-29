from lib import *
import base64
bodies=[]
def llm(h,b): bodies.append(b); return 500,{},b'{}'
lp,_=listener(llm)
s=Srv('misc',vlimit=4000000)
def peak(f):
    pk=[0]; st=[0]
    def m():
        while not st[0]:
            try: pk[0]=max(pk[0],s.rss() or 0)
            except Exception: pass
            time.sleep(.01)
    t=threading.Thread(target=m); t.start(); r=f(); st[0]=1; t.join(); return r,pk[0]
try:
    s.wait(); ck=s.setup(); print('rss',s.rss())
    for mb in(5,20):
        b='{"username":['+'0,'*(mb*500000)+'0],"password":"x"}'
        print('login body MB',mb,'(no session)',peak(lambda:s.req('POST','/api/v1/auth/login',b,headers={'Content-Type':'application/json'},timeout=90)[0]))
    b='{"a":['+'{"":{}},'*(1250000)+'0]}'
    print('login 10 MB of nested objects',peak(lambda:s.req('POST','/api/v1/auth/login',b,headers={'Content-Type':'application/json'},timeout=90)[0]))
    b='x'*50_000_000; print('POST /api/user-config 50 MB no session',peak(lambda:s.req('POST','/api/user-config',b,timeout=90)[0]))
    s.req('POST','/api/v1/admin/users',{'username':'bob','password':'user-password-1'},ck); B=s.login('bob','user-password-1')
    s.req('PUT','/api/v1/admin/provider-settings',{'LLM':'custom','CUSTOM_LLM_URL':f'http://127.0.0.1:{lp}/v1','CUSTOM_LLM_API_KEY':'k','CUSTOM_MODEL':'m'},ck)
    bd='xx'; d=open(REPO+'/parity/fixtures/deck.pptx','rb').read()
    st,pv=s.req('POST','/api/v1/ppt/template/fonts-upload-and-slides-preview',(f'--{bd}\r\nContent-Disposition: form-data; name="pptx_file"; filename="deck.pptx"\r\nContent-Type: application/octet-stream\r\n\r\n').encode()+d+f'\r\n--{bd}--\r\n'.encode(),B,{'Content-Type':'multipart/form-data; boundary='+bd})
    st,t=s.req('POST','/api/v1/ppt/template/async',{'pptx_url':pv['pptx_url'],'slide_image_urls':['/app_data/userConfig.json']*len(pv['slide_image_urls']),'fonts':{}},B)
    for i in range(30):
        if bodies: break
        time.sleep(.3)
    cfg=open(s.data+'/userConfig.json','rb').read(); print('/app_data/userConfig.json URL reached the model:',any(base64.b64encode(cfg)[:200] in x for x in bodies),'holds AUTH_SECRET_KEY',b'AUTH_SECRET_KEY' in cfg)
finally: s.stop()
