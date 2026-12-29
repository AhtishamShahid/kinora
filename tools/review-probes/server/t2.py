from lib import *
import zipfile,io,re
CH={'PUPPETEER_EXECUTABLE_PATH':'/opt/pw-browsers/chromium','KINORA_CHROMIUM_NO_SANDBOX':'true'} if os.environ.get('CHROME') else {}
BE=os.environ.get('BE','native'); env={'KINORA_EXPORT_BACKEND':BE,**CH}
s=Srv('exp-'+BE,env)
secret=png(64,64,(201,13,77)); secret2=png(64,64,(9,99,199))
try:
    print('up',s.wait()); ck=s.setup()
    for u in('alice','bob'): s.req('POST','/api/v1/admin/users',{'username':u,'password':'user-password-1'},ck)
    A=s.login('alice','user-password-1'); B=s.login('bob','user-password-1')
    aid=[u for u in s.req('GET','/api/v1/admin/users',cookie=ck)[1] if u['username']=='alice'][0]['id']
    # alice's private picture, and one outside app-data
    bd='xx'; body=(f'--{bd}\r\nContent-Disposition: form-data; name="file"; filename="p.png"\r\nContent-Type: image/png\r\n\r\n').encode()+secret+f'\r\n--{bd}--\r\n'.encode()
    st,im=s.req('POST','/api/v1/ppt/images/upload',body,A,{'Content-Type':'multipart/form-data; boundary='+bd}); print('alice upload',st,str(im)[:260])
    f=[os.path.join(r,x) for r,_,fs in os.walk(s.data+'/images/users/'+aid) for x in fs][0]; rel='/app_data'+f[len(s.data):]
    out=s.d+'/outside.png'; open(out,'wb').write(secret2)
    print('bob GET alice image',s.req('GET',rel,cookie=B,raw=True)[0])
    inner,ilog=listener(lambda h,b:(200,{'Content-Type':'image/png'},secret))
    redir,rlog=listener(lambda h,b:(302,{'Location':f'http://127.0.0.1:{inner}/internal.png'},b''),'127.0.0.2')
    txt,tlog=listener(lambda h,b:(200,{'Content-Type':'text/html'},b'<h1>INTERNAL-SECRET-TEXT</h1>'),'127.0.0.3')
    def exp(name,html,fmt,cookie=B):
        pid,_=smart(s,cookie,SEC%html); n0=(len(ilog),len(rlog),len(tlog))
        st,d=s.req('POST','/api/export-presentation',{'id':pid,'format':fmt,'title':name},cookie,timeout=100)
        if st!=200: print(name,fmt,st,d); return
        url=d.get('path') or d.get('url') or list(d.values())[-1]
        st,b=s.req('GET',url,cookie=cookie,raw=True)
        if fmt=='pptx':
            z=zipfile.ZipFile(io.BytesIO(b)); m=[(i,z.read(i)) for i in z.namelist() if 'media' in i]
            hit=['ALICE' if x==secret else 'OUTSIDE' if x==secret2 else i+':%d'%len(x) for i,x in m]
        else:
            open(s.d+f'/{name}.pdf','wb').write(b); hit=len(b)
        print(name,fmt,st,'media',hit,'reqs inner/redir/text',len(ilog)-n0[0],len(rlog)-n0[1],len(tlog)-n0[2])
    bg=lambda u:f'<div style="position:absolute;left:100px;top:100px;width:300px;height:300px;background-image:url({u});background-size:cover"></div>'
    img=lambda u:f'<img src="{u}" style="position:absolute;left:100px;top:100px;width:300px;height:300px">'
    for fmt in('pptx','pdf'):
        for lab,u in(('alice-file','file://'+f),('outside-file','file://'+out),('alice-url',rel)):
            exp('bg-'+lab,bg(u),fmt); exp('img-'+lab,img(u),fmt)
        for lab,u in(('loop',f'http://127.0.0.1:{inner}/a.png'),('loop-name',f'http://localtest.invalid/a.png'),('dec',f'http://2130706433:{inner}/a.png'),('two',f'http://127.0.0.2:{redir}/r.png')):
            exp('img-'+lab,img(u),fmt); exp('bg-'+lab,bg(u),fmt)
        exp('iframe',f'<iframe src="http://127.0.0.3:{txt}/x" style="position:absolute;left:0;top:0;width:900px;height:500px"></iframe>',fmt)
        exp('iframe-file',f'<iframe src="file://{s.data}/userConfig.json" style="position:absolute;left:0;top:0;width:900px;height:500px"></iframe>',fmt)
finally: s.stop()
