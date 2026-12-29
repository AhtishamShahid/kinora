#!/usr/bin/env python3
"""Local-only: starts the debug server per case, posts one crafted deck, reports whether it is alive."""
import subprocess, os, sys, json, time, socket, shutil, urllib.request, urllib.error
V='/tmp/claude-0/s/791557286697/scratchpad/val'; SRC='/tmp/claude-0/s/791557286697/scratchpad/src'; W=V+'/out-smart/http'
def port():
    s=socket.socket(); s.bind(('127.0.0.1',0)); p=s.getsockname()[1]; s.close(); return p
op=urllib.request.build_opener(urllib.request.ProxyHandler({}))
class S:
    def __init__(s,name,settings=None):
        s.wd=f'{W}/{name}'; shutil.rmtree(s.wd,ignore_errors=True)
        for d in 'exports images uploads fonts templates pptx-to-html pptx-to-json'.split(): os.makedirs(f'{s.wd}/data/{d}')
        os.makedirs(s.wd+'/tmp'); s.port=port(); mp=port(); s.mock=f'http://127.0.0.1:{mp}'
        s.log=open(s.wd+'/server.log','w'); env={'PATH':os.environ['PATH'],'HOME':s.wd}
        s.m=subprocess.Popen([V+'/bin/parity-mock-llm','--addr',f'127.0.0.1:{mp}','--record-dir',s.wd+'/rec','--script',V+'/smart/parity/mock/llm-script.json'],env=env,cwd=s.wd,stdout=s.log,stderr=s.log)
        env.update(APP_DATA_DIRECTORY=s.wd+'/data',TEMP_DIRECTORY=s.wd+'/tmp',USER_CONFIG_PATH=s.wd+'/data/userConfig.json',DISABLE_ANONYMOUS_TRACKING='true',
          MEM0_ENABLED='false',KINORA_LISTEN=f'127.0.0.1:{s.port}',KINORA_TEMPLATES_DIR=SRC+'/templates',KINORA_STATIC_DIR=SRC+'/servers/fastapi/static',
          HTTPS_PROXY='http://127.0.0.1:1',HTTP_PROXY='http://127.0.0.1:1',NO_PROXY='127.0.0.1',PRESENTATION_GENERATION_MODE='both',KINORA_ICON_STORE=V+'/smart/crates/kinora-server/data/icons/icons-vectorstore.bin')
        s.p=subprocess.Popen(['bash','-c','ulimit -v 6000000; ulimit -c 0; exec '+V+'/bin/kinora'],env=env,cwd=s.wd,stdout=s.log,stderr=s.log); s.cookie=''
        for _ in range(200):
            try: s.call('GET','/api/v1/auth/status'); break
            except Exception: time.sleep(.1)
        cr={'username':'admin','password':'admin-password-1'}
        s.call('POST','/api/v1/auth/setup',cr); s.call('POST','/api/v1/auth/login',cr)
        print('  settings',s.call('PUT','/api/v1/admin/provider-settings',settings or {'LLM':'custom','CUSTOM_LLM_URL':s.mock+'/v1','CUSTOM_LLM_API_KEY':'x','CUSTOM_MODEL':'mock-model','DISABLE_IMAGE_GENERATION':True})[0])
    def call(s,m,u,b=None,t=60,raw=None,ct='application/json'):
        d=raw if raw is not None else (json.dumps(b).encode() if b is not None else None)
        r=urllib.request.Request(f'http://127.0.0.1:{s.port}{u}',data=d,method=m,headers={'content-type':ct,**({'cookie':s.cookie} if s.cookie else {})})
        try: x=op.open(r,timeout=t)
        except urllib.error.HTTPError as e: x=e
        for c in x.headers.get_all('set-cookie') or []:
            if c.startswith('kinora_session='): s.cookie=c.split(';')[0]
        t=x.read().decode('utf8','replace')
        try: return x.status,json.loads(t)
        except ValueError: return x.status,t
    def attack(s,label,*a,**k):
        t0=time.time()
        try: r=s.call(*a,**k); r=(r[0],str(r[1])[-160:])
        except Exception as e: r=repr(e)[:120]
        time.sleep(1); print(f'  {label}: {r} in {time.time()-t0:.1f}s; process',"ALIVE" if s.p.poll() is None else f'DEAD rc={s.p.returncode}')
    def stop(s):
        if s.p.poll() is None:
            c=open(f'/proc/{s.p.pid}/stat').read().split(); print('  cpu ticks at end',c[13],'threads',c[19])
        for p in (s.p,s.m):
            if p.poll() is None: p.kill(); p.wait()
        s.log.close(); print('  log:',*[l.strip()[:230] for l in open(s.wd+'/server.log',errors='replace') if any(w in l for w in ('panicked','overflow','memory allocation','byte index','Backtrack'))][:4],sep='\n    ')
def deck(s,mode,slide,n=3):
    c,p=s.call('POST','/api/v1/ppt/presentation/create',{'content':'probe','n_slides':n,'language':'English','generation_mode':mode}); pid=p['id']
    sl={'presentation':pid,'layout_group':'smart' if mode=='smart' else 'g','layout':'smart' if mode=='smart' else 'l','index':0,'content':{'title':'x'},**slide}
    c,r=s.call('PATCH','/api/v1/ppt/presentation/update',{'id':pid,'title':'t','slides':[sl]}); print('  saved',c,'' if c==200 else str(r)[:200]); return pid
ROOT='<section class="relative h-[720px] w-[1280px] overflow-hidden" data-slide-type="title">'
def smart(name,html,t=60):
    print('==',name); s=S(name)
    try: pid=deck(s,'smart',{'html_content':html}); s.attack('stream','GET',f'/api/v1/ppt/presentation/stream/{pid}',t=t)
    finally: s.stop()
def exp(name,slide,mode='standard',t=60,fmt='pdf'):
    print('==',name); s=S(name)
    try: pid=deck(s,mode,slide); s.attack('export','POST',f'/api/v1/ppt/presentation/{pid}/export',{'export_as':fmt},t=t)
    finally: s.stop()
ui=lambda e:{'ui':{'elements':[e]}}
P={'position':{'x':0,'y':0},'size':{'width':100,'height':100}}
C={
 'f2':lambda:smart('f2',ROOT+'<div>'*20000+'x</section>'),
 'f9':lambda:smart('f9',ROOT+'a'+' '*1500+'b</section>'),
 'f10':lambda:smart('f10',ROOT+'<canvas '*2000+'</section>',t=12),
 'f5':lambda:exp('f5',ui({'type':'svg',**P,'svg':'<svg xmlns="http://www.w3.org/2000/svg"><text>'+'<tspan>'*50000+'x'+'</tspan>'*50000+'</text></svg>'})),
 'f6':lambda:exp('f6',ui({'type':'list-view',**P,'count':1e15,'item':{'type':'text','text':'a'}})),
 'f6g':lambda:exp('f6g',ui({'type':'flex',**P,'children':[{'type':'grid','columns':1e15,'children':[{'type':'text','text':'a'}]}]})),
 'f16':lambda:exp('f16',ui({'type':'svg',**P,'svg':'<div>'*20000}),t=90),
 'f11':lambda:exp('f11',ui({'type':'image',**P,'data':'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><text>50% \u2013 x</text></svg>','name':'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><text>50% \u2013 x</text></svg>'})),
 'f12g':lambda:exp('f12g',{'html_content':ROOT+'<div style="background-image:linear-gradient(red,blue\uff09;width:9px;height:9px"></div></section>'},mode='smart'),
}
def tsp(n): return exp(f'f5_{n}',ui({'type':'svg',**P,'svg':'<svg xmlns="http://www.w3.org/2000/svg"><text>'+'<tspan>'*n+'x'+'</tspan>'*n+'</text></svg>'}))
for _n in (1000,2000,5000): C[f'f5_{_n}']=lambda n=_n:tsp(n)
for _n in (500,1000,2000,4000): C[f'f16_{_n}']=lambda n=_n:exp(f'f16_{n}',ui({'type':'svg',**P,'svg':'<div>'*n}))
C['f12g2']=lambda:exp('f12g2',{'html_content':ROOT+'<div style="width:9px;height:9px;background-image:linear-gradient(red,blue\uff09">x</div></section>'},mode='smart')
C['f12nth']=lambda:exp('f12nth',{'html_content':ROOT+'<style>div:nth-child(-n-2147483647){color:red}</style><div>x</div></section>'},mode='smart')
C['f12v2']=lambda:exp('f12v2',ui({'type':'svg',**P,'svg':'<div style="width:9px;height:9px;background-image:linear-gradient(red,blue\uff09">x</div><math><mstyle scriptlevel="+\u00e9"><mi>x</mi></mstyle></math>'}))
C['chain']=lambda:smart('chain',ROOT+'<div class="absolute w-full h-full">'*24+'x'+'</div>'*24+'</section>',t=30)
C['f2a']=lambda:smart('f2a',ROOT+'<div a>'*20000+'x</section>')
C['span']=lambda:exp('span',ui({'type':'grid',**P,'columns':2,'children':[{'type':'text','text':'a','layout':{'rowSpan':1e12}}]}),t=25)
C['fill']=lambda:exp('fill',ui({'type':'svg',**P,'svg':'<svg><rect fill="'+'url(#a) '*5000+'" width="5" height="5"/></svg>'}))
C['g']=lambda:exp('g',ui({'type':'svg',**P,'svg':'<svg>'+'<g>'*1000+'<rect width="5" height="5"/></svg>'}))
C['md']=lambda:exp('md',ui({'type':'chart','chartType':'bar',**P,'title':'a '*300000,'data':[{'label':'a','value':1}]}))
C['pct_pptx']=lambda:exp('pct_pptx',ui({'type':'svg',**P,'svg':'<img style="width:9px;height:9px;display:block" src="data:image/svg+xml,<svg xmlns=\'http://www.w3.org/2000/svg\' width=\'9\' height=\'9\'><desc>5% \u2013x</desc></svg>">'}),fmt='pptx')
def google():
    print('== google'); s=S('google',{'LLM':'google','GOOGLE_API_KEY':'x','GOOGLE_MODEL':'gemini-2.5-flash','DISABLE_IMAGE_GENERATION':True})
    try:
        b='bnd'; d=open(V+'/smart/parity/fixtures/deck.pptx','rb').read()
        raw=(f'--{b}\r\nContent-Disposition: form-data; name="pptx_file"; filename="deck.pptx"\r\nContent-Type: application/octet-stream\r\n\r\n').encode()+d+f'\r\n--{b}--\r\n'.encode()
        c,r=s.call('POST','/api/v1/ppt/template/fonts-upload-and-slides-preview',raw=raw,ct='multipart/form-data; boundary='+b,t=100); print('  preview',c,str(r)[:150])
        c,r=s.call('POST','/api/v1/ppt/template/async',{'pptx_url':r['pptx_url'],'slide_image_urls':['abcd\u00e9'],'fonts':{},'name':'n'}); print('  async',c,str(r)[:120]); time.sleep(8)
        s.attack('status','GET','/api/v1/auth/status')
    finally: s.stop()
C['google']=google
C['span2']=lambda:exp('span2',ui({'type':'flex','position':{'x':0,'y':0},'children':[{'type':'flex','children':[{'type':'grid','columns':2,'children':[{'type':'text','text':'a','layout':{'rowSpan':1e12}}]}]}]}),t=25)
C['ncount']=lambda:exp('ncount',ui({'type':'flex',**P,'count':300,'item':{'type':'flex','count':300,'item':{'type':'flex','count':300,'item':{'type':'text','text':'a'}}}}),t=25)
if __name__=='__main__':
    for k in sys.argv[1:]: C[k]()
