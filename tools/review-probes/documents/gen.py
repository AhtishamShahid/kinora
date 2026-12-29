import zipfile, struct, zlib, os, sys
D=os.path.join(os.path.dirname(os.path.abspath(__file__)),"in")
def w(n,b): open(os.path.join(D,n),"wb").write(b)
def zf(n,m,store=False):
    with zipfile.ZipFile(os.path.join(D,n),"w",zipfile.ZIP_DEFLATED) as z:
        for k,v in m.items(): z.writestr(k,v)
W='xmlns:w="urn:w"'
def nest(tag,n): return (f"<{tag}>"*n+f"</{tag}>"*n)
for n in (1000,200000):
    x=f'<w:document {W}>'+nest("w:p",n)+'</w:document>'
    zf(f"01-nest{n}.docx",{"word/document.xml":x})
    zf(f"01-nest{n}.odt",{"content.xml":x})
A='xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'
R='http://schemas.openxmlformats.org/officeDocument/2006/relationships/'
def rels(l): return '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'+''.join(f'<Relationship Id="{i}" Type="{R}{t}" Target="{g}"/>' for i,t,g in l)+'</Relationships>'
def deck(name,sp,srels=[],extra={}):
    m={"[Content_Types].xml":'<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>',
     "_rels/.rels":rels([("r1","officeDocument","ppt/presentation.xml")]),
     "ppt/presentation.xml":f'<p:presentation {A}><p:sldIdLst><p:sldId id="256" r:id="r1"/></p:sldIdLst><p:sldSz cx="9144000" cy="5143500"/></p:presentation>',
     "ppt/_rels/presentation.xml.rels":rels([("r1","slide","slides/slide1.xml")]),
     "ppt/slides/slide1.xml":f'<p:sld {A}><p:cSld><p:spTree>{sp}</p:spTree></p:cSld></p:sld>',
     "ppt/slides/_rels/slide1.xml.rels":rels(srels)}
    m.update(extra); zf(name,m)
XF='<a:off x="0" y="0"/><a:ext cx="3000000" cy="3000000"/>'
def sp(body): return f'<p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm>{XF}</a:xfrm><a:prstGeom prst="rect"/></p:spPr><p:txBody><a:bodyPr/>{body}</p:txBody></p:sp>'
def para(b,t="hi"): return f'<a:p><a:pPr>{b}</a:pPr><a:r><a:rPr lang="en"><a:latin typeface="Zed"/></a:rPr><a:t>{t}</a:t></a:r></a:p>'
deck("00-ok.pptx",sp(para("")))
deck("01-nest200000.pptx",nest("p:grpSp",200000))
deck("01-nest1000.pptx",nest("p:grpSp",1000))
pic=f'<p:pic><p:nvPicPr><p:cNvPr id="3" name="i"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rI"/></p:blipFill><p:spPr><a:xfrm>{XF}</a:xfrm></p:spPr></p:pic>'
deck("11-euro.pptx",pic,[("rI","image","../media/100%€.png")])
def roman(at): return para(f'<a:buFont typeface="Arial"/><a:buAutoNum type="romanUcPeriod" startAt="{at}"/>')
deck("15-roman.pptx",sp(roman(9000000000000000)))
deck("15-roman-ok.pptx",sp(roman(4)))
deck("15-roman-neg.pptx",sp(para('<a:buAutoNum type="alphaLcPeriod" startAt="-9223372036854775808"/>')))
deck("15-num-max.pptx",sp(para('<a:buAutoNum type="alphaLcPeriod" startAt="9223372036854775807"/>')*2))
gf=f'<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="c"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm>{XF}</p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" r:id="rC"/></a:graphicData></a:graphic></p:graphicFrame>'
for tag,cnt in (("ok",2),("huge",9000000000000000000),("big",50000000)):
    c=f'<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" {A}><c:chart><c:plotArea><c:barChart><c:ser><c:cat><c:strRef><c:strCache><c:ptCount val="{cnt}"/><c:pt idx="0"><c:v>a</c:v></c:pt></c:strCache></c:strRef></c:cat><c:val><c:numRef><c:numCache><c:ptCount val="2"/><c:pt idx="0"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>'
    deck(f"15-chart-{tag}.pptx",gf,[("rC","chart","../charts/chart1.xml")],{"ppt/charts/chart1.xml":c})
deck("23-slip.pptx",sp(para("")),[],{"ppt/fonts/../../../../VAL-SLIP.fntdata":b"not a font","ppt/fonts/font1.fntdata":b"x"})
for n in (10000,20000,40000):
    at=" ".join(f'a{i}="1"' for i in range(n))
    zf(f"42-attr{n}.docx",{"word/document.xml":f'<w:document {W} {at}/>'})
    deck(f"42-attr{n}.pptx",f"<p:x {at}/>"+sp(para("")))
    w(f"42-attr{n}.svg",f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M0 0h1" {at}/></svg>'.encode())
ns=" ".join(f'xmlns:n{i}="u{i}"' for i in range(20000))
zf("42-ns.docx",{"word/document.xml":f'<w:document {W} {ns}>'+"<n0:a/>"*20000+'</w:document>'})
# images
def ch(t,d): return struct.pack(">I",len(d))+t+d+struct.pack(">I",zlib.crc32(t+d))
def png(a,b,ct=2,bd=8,data=b""): return b"\x89PNG\r\n\x1a\n"+ch(b"IHDR",struct.pack(">IIBBBBB",a,b,bd,ct,0,0,0))+ch(b"IDAT",data or zlib.compress(b"\0"))+ch(b"IEND",b"")
w("07-huge.png",png(100000,2147483647)); w("07-20k.png",png(60000,60000)); w("07-ok.png",png(1,1,data=zlib.compress(b"\0abc")))
gif=lambda a,b:b"GIF89a"+struct.pack("<HH",a,b)+b"\x80\0\0"+b"\0\0\0\xff\xff\xff"+b"\x2c"+struct.pack("<HHHH",0,0,1,1)+b"\0\x02\x02\x44\x01\0\x3b"
w("07-65535.gif",gif(65535,65535)); w("07-ok.gif",gif(1,1))
def bmp(bits,a=1,b=1,comp=0): return b"BM"+struct.pack("<IHHI",100,0,0,54)+struct.pack("<IiiHHIIiiII",40,a,b,1,bits,comp,0,0,0,0,0)+b"\0"*16
w("15-bits0.bmp",bmp(0)); w("15-ok.bmp",bmp(24)); w("15-big.bmp",bmp(8,16384,16384,1))
def tiff(tags,data):
    # tags: (id,type,list)
    sz={3:2,4:4}; f={3:"H",4:"I"}; n=len(tags); base=8+2+12*n+4; extra=b""; ents=b""
    def pack(t,v): return struct.pack("<%d%s"%(len(v),f[t]),*v)
    out=[]
    doff=base+sum(len(pack(t,v)) for _,t,v in tags if len(pack(t,v))>4)
    for i,t,v in sorted(tags):
        if i==273: v=[doff+o for o in v]
        p=pack(t,v)
        if len(p)>4: ents+=struct.pack("<HHII",i,t,len(v),base+len(extra)); extra+=p
        else: ents+=struct.pack("<HHI",i,t,len(v))+p.ljust(4,b"\0")
    return b"II*\0"+struct.pack("<I",8)+struct.pack("<H",n)+ents+b"\0"*4+extra+data
def tf(wd,h,bps,ph,spp,planar,extra=[]):
    ln=wd*h*bps//8
    off=[i*ln for i in range(spp)] if planar==2 else [0]
    cnt=[ln]*spp if planar==2 else [ln*spp]
    return tiff([(256,3,[wd]),(257,3,[h]),(258,3,[bps]*spp),(259,3,[1]),(262,3,[ph]),(273,4,off),(277,3,[spp]),(278,3,[h]),(279,4,cnt),(284,3,[planar])]+extra,b"\x10"*(ln*spp))
w("15-planar.tif",tf(4,4,8,2,3,2)); w("15-ok.tif",tf(4,4,8,2,3,1)); w("15-cmap16.tif",tf(4,4,16,3,1,1,[(320,3,[0]*48)]))
# pdf
def pdf(objs):
    out=b"%PDF-1.4\n"; off=[]
    for i,o in enumerate(objs,1):
        off.append(len(out)); out+=b"%d 0 obj\n"%i+o+b"\nendobj\n"
    x=len(out); out+=b"xref\n0 %d\n0000000000 65535 f \n"%(len(objs)+1)+b"".join(b"%010d 00000 n \n"%o for o in off)
    return out+b"trailer<</Size %d/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF"%(len(objs)+1,x)
def st(d,c): return b"<<"+d+b"/Length %d>>stream\n"%len(c)+c+b"\nendstream"
def page(res,c,box=b"0 0 200 200"): return [b"<</Type/Catalog/Pages 2 0 R>>",b"<</Type/Pages/Kids[3 0 R]/Count 1>>",b"<</Type/Page/Parent 2 0 R/MediaBox["+box+b"]/Contents 4 0 R/Resources<<"+res+b">>>>",st(b"",c)]
def chain(n):
    o=page(b"/XObject<</F 5 0 R>>",b"/F Do")
    for i in range(n): o.append(st(b"/Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</F %d 0 R>>>>"%min(6+i,4+n),b"/F Do"))
    return pdf(o)
w("04-chain4000.pdf",chain(4000)); w("04-chain20.pdf",chain(20))
def fan(depth,k):
    o=page(b"/XObject<</F 5 0 R>>",b"/F Do")
    for i in range(depth): o.append(st(b"/Type/XObject/Subtype/Form/BBox[0 0 9 9]/Resources<</XObject<</F %d 0 R>>>>"%min(6+i,4+depth),b"/F Do "*k))
    return pdf(o)
w("04-fan.pdf",fan(24,4))
w("08-box.pdf",pdf(page(b"",b"",b"0 0 2000000 2000000"))); w("08-14400.pdf",pdf(page(b"",b"",b"0 0 14400 14400")))
im=b"/Type/XObject/Subtype/Image/Width 1/Height 1/BitsPerComponent 8"
w("new-smask-self.pdf",pdf(page(b"/XObject<</I 5 0 R>>",b"100 0 0 100 0 0 cm /I Do")+[st(im+b"/ColorSpace/DeviceRGB/SMask 5 0 R",b"abc")]))
w("new-indexed-self.pdf",pdf(page(b"/XObject<</I 5 0 R>>",b"100 0 0 100 0 0 cm /I Do")+[st(im+b"/ColorSpace 6 0 R",b"a"),b"[/Indexed 6 0 R 1 (abcdef)]"]))
F=b"/Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>"
w("new-farx.pdf",pdf(page(F,b"BT /F1 0.01 Tf 1 0 0 1 0 100 Tm (hello world text here) Tj 1 0 0 1 100000000 100 Tm (far) Tj ET "*8,b"0 0 200000000 200")))
w("11-svgurl.txt","data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'><text>50%–x</text></svg>".encode())
# second batch
w("new-gif-noext",gif(65535,65535))
zf("new-bomb.docx",{"word/document.xml":f'<w:document {W}><w:t>'+"a"*400000000+'</w:t></w:document>'})
zf("new-tags.docx",{"word/document.xml":f'<w:document {W}>'+"<w:b/>"*8000000+'</w:document>'})
la=" ".join(f'a{i}="1"' for i in range(20000))
deck("42-latin20000.pptx",sp(para("").replace('<a:latin typeface','<a:latin '+la+' typeface')))
w("new-farx2.pdf",pdf(page(F,b"BT /F1 10 Tf 1 0 0 1 10 100 Tm (hello world text here padding padding padding padding padding padding padding padding padding padding) Tj 1 0 0 1 100000000 100 Tm (far far far far) Tj ET",b"0 0 200000000 200")))
w("new-width-range.pdf",pdf(page(b"/Font<</F1 5 0 R>>",b"BT /F1 10 Tf (ab) Tj ET")+[b"<</Type/Font/Subtype/Type0/BaseFont/X/Encoding/Identity-H/DescendantFonts[<</Type/Font/Subtype/CIDFontType2/BaseFont/X/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/W["+b"0 16000000 500 "*50+b"]>>]>>"]))

gf2=lambda a,b,l,t,fw,fh:b"GIF89a"+struct.pack("<HH",a,b)+b"\x80\0\0"+b"\0\0\0\xff\xff\xff"+b"\x2c"+struct.pack("<HHHH",l,t,fw,fh)+b"\0\x02\x02\x44\x01\0\x3b"
w("new-gif-w0.gif",gf2(4,4,0,0,0,1)); w("new-gif-off.gif",gf2(4,4,60,3,1,1))
def smc(n,cyc=False):
    o=page(b"/XObject<</I 5 0 R>>",b"100 0 0 100 0 0 cm /I Do")
    for i in range(n):
        nx=6+i if i<n-1 else (5 if cyc else 0)
        o.append(st(im+(b"/ColorSpace/DeviceRGB" )+(b"/SMask %d 0 R"%nx if nx else b""),b"abc"))
    return pdf(o)
w("new-smask-2cycle.pdf",smc(2,True)); w("new-smask-chain3.pdf",smc(3)); w("new-smask-chain20000.pdf",smc(20000))
def ixc(n):
    o=page(b"/XObject<</I 5 0 R>>",b"100 0 0 100 0 0 cm /I Do")+[st(im+b"/ColorSpace 6 0 R",b"a")]
    for i in range(n): o.append(b"[/Indexed %s 1 (abcdef)]"%(b"%d 0 R"%(7+i) if i<n-1 else b"/DeviceRGB"))
    return pdf(o)
w("new-indexed-chain.pdf",ixc(20000))
