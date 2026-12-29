from lib import *
import concurrent.futures as cf
def sec(n,f):
    print('=== '+n); 
    try: f()
    except Exception as e: import traceback; print('EXC',repr(e)); traceback.print_exc(limit=3,file=sys.stdout)
def w26():
    s=Srv('hook')
    hold=[]
    inner,ilog=listener(lambda h,b:(200,{},b'ok')); red,rlog=listener(lambda h,b:(307,{'Location':f'http://127.0.0.1:{inner}/after-redirect'},b''))
    q=socket.socket(); q.bind(('127.0.0.1',0)); q.listen(8); qp=q.getsockname()[1]; q.settimeout(20)
    try:
        s.wait(); ck=s.setup(); s.req('POST','/api/v1/admin/users',{'username':'bob','password':'user-password-1'},ck); B=s.login('bob','user-password-1')
        for u in(f'http://127.0.0.1:{red}/hook',f'http://127.0.0.1:{qp}/slow'): print('subscribe',s.req('POST','/api/v1/webhook/subscribe',{'url':u,'event':'presentation.generation.failed','secret':'BOBSECRET'},B)[0])
        st,d=s.req('POST','/api/v1/ppt/presentation/generate',{'content':'hello','n_slides':2,'template':'general'},B); print('generate',st,str(d)[:120])
        c,_=q.accept(); t=time.time(); c.recv(4096); c.settimeout(38); time.sleep(2)
        print('redirect target got',[(m,p,h.get('authorization') or h.get('Authorization'),b[:60]) for m,p,h,b in ilog])
        try: r=c.recv(1); print('hung conn closed after',time.time()-t,r)
        except socket.timeout: print('silent endpoint: connection still open after',round(time.time()-t),'s')
    finally: s.stop()
def w27():
    s=Srv('owui'); P=png(16,16,(1,2,3))
    other,olog=listener(lambda h,b:(200,{'Content-Type':'image/png'},P),'127.0.0.2')
    main,mlog=listener(lambda h,b:(200,{'Content-Type':'application/json'},json.dumps([{'url':f'http://127.0.0.2:{other}/x.png'}]).encode()))
    try:
        s.wait(); ck=s.setup()
        s.req('PUT','/api/v1/admin/provider-settings',{'IMAGE_PROVIDER':'open_webui','OPEN_WEBUI_IMAGE_URL':f'http://127.0.0.1:{main}/api/v1','OPEN_WEBUI_IMAGE_API_KEY':'OWUI-SECRET'},ck)
        print('generate',s.req('GET','/api/v1/ppt/images/generate?prompt=lake',cookie=ck)[0]); print('other host saw',[(p,h.get('authorization') or h.get('Authorization')) for _,p,h,_ in olog])
    finally: s.stop()
def w29():
    s=Srv('multi'); s.wait(); ck=s.setup(); pid,d=smart(s,ck,SEC%'<p>hi</p>'); sid=d['slides'][0]['id']
    # a standard blank deck too
    st,bl=s.req('POST','/api/v1/ppt/presentation/create/blank',{},ck); s.stop()
    shutil.copy(s.data+'/fastapi.db',s.d+'/multi.db')
    s2=Srv('multi',{'DISABLE_AUTH':'true'},fresh=False)
    try:
        print('up',s2.wait()); st,g=s2.req('GET','/api/v1/ppt/presentation/'+pid); print('read',st,len(g['slides']))
        st,r=s2.req('PATCH','/api/v1/ppt/presentation/update',{'id':pid,'slides':g['slides']}); print('29 save same slides',st,str(r)[:120])
        print('regenerate',s2.req('POST',f'/api/v1/ppt/presentation/{pid}/regenerate')[0],'slides left',len(s2.req('GET','/api/v1/ppt/presentation/'+pid)[1]['slides']))
        st,g=s2.req('GET','/api/v1/ppt/presentation/'+bl['id'])
        st,r=s2.req('POST','/api/v1/ppt/presentation/edit',{'presentation_id':bl['id'],'slides':[{'index':0,'content':{'title':'new'}}],'export_as':'pptx'}); print('edit',st,'slides now',len(s2.req('GET','/api/v1/ppt/presentation/'+bl['id'])[1]['slides']))
        ns=[dict(x) for x in g['slides']]; 
        for x in ns: x.pop('id')
        st,r=s2.req('PATCH','/api/v1/ppt/presentation/update',{'id':bl['id'],'slides':ns}); print('save with new ids',st,'slides now',len(s2.req('GET','/api/v1/ppt/presentation/'+bl['id'])[1]['slides']))
        os.system(f"grep -i unique {s2.log} | head -2 | cut -c1-250")
    finally: s2.stop()
def w38():
    s=Srv('txn',{'DISABLE_AUTH':'true'})
    try:
        s.wait(); st,bl=s.req('POST','/api/v1/ppt/presentation/create/blank',{})
        c=sqlite3.connect(s.data+'/fastapi.db',timeout=5); c.execute("CREATE TRIGGER t BEFORE INSERT ON slides BEGIN SELECT RAISE(ABORT,'disk full (simulated)'); END"); c.commit()
        st,r=s.req('POST','/api/v1/ppt/presentation/edit',{'presentation_id':bl['id'],'slides':[{'index':0,'content':{'title':'new'}}],'export_as':'pptx'})
        print('38 edit with failing insert',st,'slides left',len(s.req('GET','/api/v1/ppt/presentation/'+bl['id'])[1]['slides']))
        st,b2=0,0; c.execute('DROP TRIGGER t'); c.commit()
        st,b2=s.req('POST','/api/v1/ppt/presentation/create/blank',{}); c.execute("CREATE TRIGGER t BEFORE INSERT ON slides BEGIN SELECT RAISE(ABORT,'x'); END"); c.commit()
        g=s.req('GET','/api/v1/ppt/presentation/'+b2['id'])[1]
        st,r=s.req('PATCH','/api/v1/ppt/presentation/update',{'id':b2['id'],'slides':g['slides']}); print('control: update (one transaction)',st,'slides left',len(s.req('GET','/api/v1/ppt/presentation/'+b2['id'])[1]['slides']))
    finally: s.stop()
def w36():
    def llm(h,b):
        time.sleep(3); return 200,{'Content-Type':'application/json'},json.dumps({'id':'x','object':'chat.completion','created':1,'model':'m','choices':[{'index':0,'finish_reason':'stop','message':{'role':'assistant','content':'<section>EDITED BY MODEL</section>'}}],'usage':{'prompt_tokens':1,'completion_tokens':1,'total_tokens':2}}).encode()
    lp,llog=listener(llm); s=Srv('race',{'DISABLE_AUTH':'true'})
    try:
        s.wait(); print(s.req('PUT','/api/v1/admin/provider-settings',{'LLM':'custom','CUSTOM_LLM_URL':f'http://127.0.0.1:{lp}/v1','CUSTOM_LLM_API_KEY':'k','CUSTOM_MODEL':'m'})[0])
        pid,d=smart(s,None,SEC%'<p>hi</p>'); sl=d['slides'][0]; R=[]
        th=threading.Thread(target=lambda:R.append(s.req('POST','/api/v1/ppt/slide/edit-html',{'id':sl['id'],'prompt':'change'}))); th.start(); time.sleep(1.2)
        sl2=dict(sl,speaker_note='TYPED BY USER',content={'title':'user title'}); print('user save meanwhile',s.req('PATCH','/api/v1/ppt/presentation/slide_update',{'slide':sl2})[0])
        th.join(); g=s.req('GET','/api/v1/ppt/presentation/'+pid)[1]['slides']; print('model edit',R[0][0],str(R[0][1])[:100],'| final note:',[x['speaker_note'] for x in g],'content',[x['content'] for x in g])
        # delete + edit: row vanishes silently
    finally: s.stop()
def w44():
    s=Srv('settings',{'DISABLE_AUTH':'true'})
    try:
        s.wait(); keys=['PEXELS_API_KEY','PIXABAY_API_KEY','TAVILY_API_KEY','EXA_API_KEY','SERPER_API_KEY','OPENAI_API_KEY','GOOGLE_API_KEY','ANTHROPIC_API_KEY']; ok=lost=0
        for n in (2,8):
          ok=lost=conf=0
          for r in range(12):
            v=f'{n}-{r}'
            with cf.ThreadPoolExecutor(n) as ex: st=dict(zip(keys[:n],ex.map(lambda k:s.req('PUT','/api/v1/admin/provider-settings',{k:v})[0],keys[:n])))
            g=s.req('GET','/api/user-config')[1]
            ok+=sum(c==200 for c in st.values()); conf+=sum(c==409 for c in st.values()); lost+=sum(c==200 and g.get(k)!=v for k,c in st.items())
          print('44 parallel',n,'answered 200:',ok,'409:',conf,'of the 200s lost:',lost)
    finally: s.stop()
def w37():
    base={'KINORA_USER_CONFIG_FROM_ENV':'true','DISABLE_AUTH':'true'}
    s=Srv('envcfg',{**base,'LLM':'openai','OPENAI_API_KEY':'first'}); s.wait(); print('first',{k:v for k,v in s.req('GET','/api/user-config')[1].items() if k in('LLM','OPENAI_API_KEY')}); s.stop()
    s=Srv('envcfg',{**base,'LLM':'anthropic','OPENAI_API_KEY':'second','ANTHROPIC_API_KEY':'an'},fresh=False); s.wait(); print('changed env',{k:v for k,v in s.req('GET','/api/user-config')[1].items() if k in('LLM','OPENAI_API_KEY','ANTHROPIC_API_KEY')}, 'file', {k:v for k,v in json.load(open(s.data+'/userConfig.json')).items() if 'KEY' in k and 'AUTH' not in k or k=='LLM'}); s.stop(); os.system(f"grep -ic 'ignored\\|differs' {s.log}")
def w46():
    for env in({}, {'PEXELS_API_KEY':'p'}):
        s=Srv('v46',{'KINORA_USER_CONFIG_FROM_ENV':'true','DISABLE_AUTH':'true',**env}) if 0 else None
        d=O+'/run/v46'; shutil.rmtree(d,ignore_errors=True); os.makedirs(d+'/appdata'); json.dump({'LLM':'presenton'},open(d+'/appdata/userConfig.json','w'))
        s=Srv('v46',{'KINORA_USER_CONFIG_FROM_ENV':'true','DISABLE_AUTH':'true','DISABLE_ANONYMOUS_TRACKING':'',**env},fresh=False); s.wait(); print('46 env',env,'-> LLM',s.req('GET','/api/user-config')[1].get('LLM')); s.stop()
def w39():
    s=Srv('mig'); s.wait(); s.stop(); db=s.data+'/fastapi.db'
    c=sqlite3.connect(db); c.execute("PRAGMA journal_mode=DELETE"); old=[l.strip() for l in open(REPO+'/crates/kinora-server/src/migrations.rs') if 0]
    c.execute("UPDATE alembic_version SET version_num=?",(os.environ['REV'],)); c.commit(); c.close()
    for i in range(3):
        s=Srv('mig',fresh=False); print('start',i,'up',s.wait(15),'exit',s.p.poll()); s.stop(); print([ (f,os.path.getsize(s.data+'/'+f)) for f in sorted(os.listdir(s.data)) if 'bak' in f])
    os.system(f"tail -4 {s.log} | cut -c1-300")
for n in os.environ['T'].split(): sec(n,globals()['w'+n])
