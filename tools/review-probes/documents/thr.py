import subprocess,os,sys,zipfile
O=sys.argv[1]; sys.argv=[O+"/gen.py"]; exec(compile(open(O+"/gen.py").read().replace('__file__','"'+O+'/gen.py"'),"gen","exec"))
def run(op,f): return subprocess.run([O+"/run.sh",op,f,"20"],capture_output=True,text=True).stdout
def bis(name,mk,op,f,hi):
    lo=10
    while hi-lo>max(8,lo//12):
        m=(lo+hi)//2; mk(m)
        if "returned" in run(op,f): lo=m
        else: hi=m
    print(name,"debug, 2 MiB: ok",lo,"fails",hi,flush=True)
bis("docx",lambda n:zf("t.docx",{"word/document.xml":f'<w:document {W}>'+nest("w:b",n)+'</w:document>'}),"doc","t.docx",60000)
bis("fonts",lambda n:deck("t.pptx",nest("p:grpSp",n)),"fonts","t.pptx",60000)
bis("edit",lambda n:deck("t.pptx",nest("p:grpSp",n)),"edit","t.pptx",60000)
bis("reader groups",lambda n:deck("t.pptx",nest("p:grpSp",n)),"read","t.pptx",2000)
bis("reader other",lambda n:deck("t.pptx",nest("p:foo",n)),"read","t.pptx",20000)
bis("pdf forms",lambda n:w("t.pdf",chain(n)),"doc","t.pdf",4000)
