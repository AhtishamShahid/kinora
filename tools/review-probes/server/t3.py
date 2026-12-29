from lib import *
import zipfile,io
s=Srv('exp-any',{'KINORA_EXPORT_BACKEND':'native'})
try:
    s.wait(); ck=s.setup(); s.req('POST','/api/v1/admin/users',{'username':'bob','password':'user-password-1'},ck); B=s.login('bob','user-password-1')
    open(s.d+'/plain.txt','w').write('PLAIN-TEXT-MARKER'); 
    import shutil as sh; sh.copy(s.data+'/userConfig.json',s.d+'/x.json')
    for lab,p in(('userConfig',s.data+'/userConfig.json'),('txt',s.d+'/plain.txt'),('passwd','/etc/passwd'),('db',s.data+'/fastapi.db'),('missing',s.d+'/nope.png'),('fifo-none','/dev/null')):
        for how in('background-image:url(file://%s)','background-image:url(file://%s#.png)','background-image:url(file://%s?.svg)'):
            pid,_=smart(s,B,SEC%('<div style="position:absolute;left:100px;top:100px;width:300px;height:300px;%s"></div>'%(how%p)))
            st,d=s.req('POST','/api/export-presentation',{'id':pid,'format':'pptx','title':'x'},B)
            if st!=200: print(lab,how[-14:],st,str(d)[:200]); continue
            st,b=s.req('GET',d.get('path') or d.get('url'),cookie=B,raw=True); z=zipfile.ZipFile(io.BytesIO(b))
            print(lab,how[-14:],[(i,len(z.read(i)),z.read(i)[:40]) for i in z.namelist() if 'media' in i])
finally: s.stop()
