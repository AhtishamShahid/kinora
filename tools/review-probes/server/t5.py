from lib import *
import base64
SP='/root/.cache/uv/archive-v0/TrQjxYHCsPVJRbtT'; M=S+'/mem/fecache'
bodies=[]
def llm(h,b):
    bodies.append(b); r=json.loads(b); txt='The reply with ALICE-CONFIDENTIAL figures'
    if r.get('stream'):
        ev=[{'choices':[{'index':0,'delta':{'role':'assistant','content':txt},'finish_reason':None}]},{'choices':[{'index':0,'delta':{},'finish_reason':'stop'}]}]
        return 200,{'Content-Type':'text/event-stream'},''.join('data: '+json.dumps({'id':'x','object':'chat.completion.chunk','created':1,'model':'m',**e})+'\n\n' for e in ev).encode()+b'data: [DONE]\n\n'
    return 200,{'Content-Type':'application/json'},json.dumps({'id':'x','object':'chat.completion','created':1,'model':'m','choices':[{'index':0,'finish_reason':'stop','message':{'role':'assistant','content':txt}}],'usage':{'prompt_tokens':1,'completion_tokens':1,'total_tokens':2}}).encode()
lp,_=listener(llm)
s=Srv('own',{'MEM0_ENABLED':'true','MEM0_TELEMETRY':'false','HF_HUB_OFFLINE':'1','MEM0_FASTEMBED_CACHE':M,'FASTEMBED_CACHE_PATH':M,'MEM0_EMBEDDER_MODEL':'sentence-transformers/all-MiniLM-L6-v2','KINORA_SPACY_MODEL_DIR':SP})
secret=png(64,64,(201,13,77))
def up(ck,url,name,data,fn,ct):
    bd='xx'; return s.req('POST',url,(f'--{bd}\r\nContent-Disposition: form-data; name="{name}"; filename="{fn}"\r\nContent-Type: {ct}\r\n\r\n').encode()+data+f'\r\n--{bd}--\r\n'.encode(),ck,{'Content-Type':'multipart/form-data; boundary='+bd})
try:
    s.wait(); ck=s.setup()
    for u in('alice','bob'): s.req('POST','/api/v1/admin/users',{'username':u,'password':'user-password-1'},ck)
    print(s.req('PUT','/api/v1/admin/provider-settings',{'LLM':'custom','CUSTOM_LLM_URL':f'http://127.0.0.1:{lp}/v1','CUSTOM_LLM_API_KEY':'k','CUSTOM_MODEL':'m'},ck)[0])
    A=s.login('alice','user-password-1'); B=s.login('bob','user-password-1')
    # 41
    pid,_=smart(s,A,SEC%'<p>hi</p>'); st,r=s.req('POST','/api/v1/ppt/chat/message',{'presentation_id':pid,'presentation_type':'smart','message':'ALICE-QUESTION about pay'},A); print('41 alice chat',st,str(r)[:200])
    cid=r.get('conversation_id'); q=f'/api/v1/ppt/chat/history?presentation_id={pid}&conversation_id={cid}'
    for i in range(20):
        st,h=s.req('GET',q,cookie=B)
        if h.get('messages'): break
        time.sleep(.5)
    print('41 bob: presentation',s.req('GET','/api/v1/ppt/presentation/'+pid,cookie=B)[0],'history',st,str(h)[:400])
    c=sqlite3.connect(s.data+'/fastapi.db'); print('41 rows by owner',c.execute('select owner_id,count(*) from chat_history_messages group by 1').fetchall()); c.close()
    # 24
    st,im=up(A,'/api/v1/ppt/images/upload','file',secret,'p.png','image/png')
    f=[os.path.join(r_,x) for r_,_,fs in os.walk(s.data+'/images/users') for x in fs][0]; rel='/app_data'+f[len(s.data):]
    st,pv=up(B,'/api/v1/ppt/template/fonts-upload-and-slides-preview','pptx_file',open(REPO+'/parity/fixtures/deck.pptx','rb').read(),'deck.pptx','application/vnd.openxmlformats-officedocument.presentationml.presentation'); print('24 preview',st,str(pv)[:200])
    n=len(pv['slide_image_urls'])
    for lab,u,needle in(('alice image',rel,secret),('userConfig.json by path',s.data+'/userConfig.json',open(s.data+'/userConfig.json','rb').read())):
        bodies.clear(); st,t=s.req('POST','/api/v1/ppt/template/async',{'pptx_url':pv['pptx_url'],'slide_image_urls':[u]*n,'fonts':{}},B)
        for i in range(30):
            if bodies: break
            time.sleep(.3)
        b64=base64.b64encode(needle); print('24',lab,'task',st,'model requests',len(bodies),'contains the file:',any(b64[:200] in x or b64[:200] in x.replace(b'\\/',b'/') for x in bodies)); time.sleep(1)
finally: s.stop()
