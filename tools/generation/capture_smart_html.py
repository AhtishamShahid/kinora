#!/usr/bin/env python3
"""Record what the old stack's Smart slide checks compute for a corpus of tricky HTML.

For each input this records:
  - `html.unescape(text)`
  - the event list of `html.parser.HTMLParser(convert_charrefs=True)` after one feed()
    and after feed()+close()
  - `inspect_smart_slide_layout(html)` (utils/smart_slide_layout.py)
  - the visible word/character counts `_validate_smart_slide_layout_safety` derives
  - the outcome of `normalize_smart_slide_html` (the HTML or the HTTPException detail)
The Rust tests (generation::pyhtml, generation::smart) replay the corpus.

Usage: <python3.11 venv> tools/generation/capture_smart_html.py <upstream servers/fastapi dir>
Writes crates/presenton-server/tests/fixtures/smart_html.json.
"""
import html
import json
import re
import sys
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, sys.argv[1])

from fastapi import HTTPException  # noqa: E402
from utils.llm_calls import generate_smart_presentation as gsp  # noqa: E402
from utils.smart_slide_layout import inspect_smart_slide_layout  # noqa: E402


class Recorder(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.events = []

    def handle_starttag(self, tag, attrs):
        self.events.append(["start", tag, [[k, v] for k, v in attrs]])

    def handle_startendtag(self, tag, attrs):
        self.events.append(["startend", tag, [[k, v] for k, v in attrs]])

    def handle_endtag(self, tag):
        self.events.append(["end", tag])

    def handle_data(self, data):
        self.events.append(["data", data])

    def handle_comment(self, data):
        self.events.append(["comment", data])

    def handle_decl(self, data):
        self.events.append(["decl", data])

    def handle_pi(self, data):
        self.events.append(["pi", data])

    def unknown_decl(self, data):
        self.events.append(["unknown_decl", data])


def events(text, close):
    p = Recorder()
    p.feed(text)
    if close:
        p.close()
    return p.events


def counts(value):
    without_scripts = gsp._SCRIPT_TAG.sub("", value)
    visible = gsp._HTML_COMMENT.sub(" ", without_scripts)
    visible = html.unescape(gsp._HTML_TAG.sub(" ", visible))
    visible = " ".join(visible.split())
    return [len(visible.split()), len(visible)]


def normalize(value):
    try:
        return {"html": gsp.normalize_smart_slide_html(value)}
    except HTTPException as exc:
        return {"error": [exc.status_code, str(exc.detail)]}


ENTITIES = [
    "plain text", "&amp;&lt;&gt;&quot;&#39;&apos;", "&ampfoo &amp;foo &notit; &notin; &not",
    "&#x110000; &#xD800; &#128; &#0; &#13; &#x80; &#1; &#11; &#xFFFE; &#65;&#x41;&#X41;",
    "&#99999999999999999999; &#; &#x; & ; &&amp; &copy &COPY; &Copy; &copy;2026",
    "&hellip;&mdash;&nbsp;&ThickSpace;&NotEqualTilde;&acE;&fjlig;", "&aelig &AElig &Aacutex &aacute;x",
    "&abcdefghijklmnopqrstuvwxyzabcdefghij; &lt&gt &LT;&GT; &unknownentitywithlongname",
    "tab\t&amp\tnew\n&lt\n", "ümlaut &uuml; 日本&#26085;", "&#x1F600; &#128512;",
]

HTMLS = [
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><h1>Hi</h1></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="absolute left-0 top-0 w-[400px] h-[200px]">A</div><div class="absolute left-[100px] top-[100px] w-[400px] h-[200px]">B</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p class="overflow-hidden">clip</p><p style="overflow: hidden">x</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="-mt-4">neg</div><div style="transform: translateX(-10px)">t</div><div class="-translate-y-[2px]">u</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="absolute inset-0" aria-hidden="true">deco</div><div class="absolute right-10 bottom-10 w-20 h-10">r</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="absolute left-[1200px] top-0 w-[200px] h-[20px]">off</div><div class="absolute top-[700px] left-0 w-[20px] h-[50px]">low</div><div class="absolute">nobox</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="relative w-full h-full"><div class="absolute left-0 right-0 top-0 bottom-0">fill</div></div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div style="position:absolute; left: 10px; top:10px; width:100px; height: 50px">s</div><div style="position: ABSOLUTE;left:-5px;top:0;width:10px;height:10px">neg</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><img src=x><svg><rect/></svg><canvas id="chart-a1b2c3" width="10" height="10"></canvas><script>(() => { new Chart(document.querySelector("#chart-a1b2c3"), {}); })();</script></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><canvas id="chart-ffffff"></canvas></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><script src="x.js">new Chart(1)</script><script>fetch("/x"); new Chart(1)</script><script>new Function("x"); new Chart(2)</script><p onclick="x()" onmouseover=\'y\' onload=z>t</p><a href="javascript:alert(1)">j</a></section>',
    '```html\n<section class="relative h-[720px] w-[1280px] overflow-hidden"><html><body><style>p{}</style><p>fenced</p></body></html></section>\n```',
    '<section class="h-[720px] w-[1280px] overflow-hidden"><p>missing relative</p></section>',
    '<div>not a section</div>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p class="truncate">t</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p style="overflow-y: auto">t</p></section>',
    '<section data-slide-type="title" class="relative h-[720px] w-[1280px] overflow-hidden"><h1>' + "word " * 85 + '</h1></section>',
    '<section data-slide-type="TOC" class="relative h-[720px] w-[1280px] overflow-hidden"><p>' + "w " * 200 + '</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>' + "word&nbsp;" * 150 + '</p><img src="a"></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>' + "x" * 1750 + '</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><!-- a comment with <p>tags</p> --><p>a &lt;b&gt; c</p><![CDATA[ raw ]]><!doctype html><?pi x?></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>unclosed <b>bold<i>it</b> after</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><P CLASS="A">upper</P><br/><br /><img/><input disabled></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p a=1 b="2" c=\'3\' d e = "5" f=&amp;g>attrs</p><p x="a&quot;b&lt;">q</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>a < b and c<d</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>x</p></section> trailing &amp',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>x</p></section> trailing &amp; done',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><style>.a{content:"</p>"}</style><script>if (a</b) {}</script><textarea>&lt;raw&gt; <b>x</b></textarea><title>T &amp; t</title><xmp><b>xmp</b></xmp></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><script>never closed',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>x</p></  p><p>y</p></></p><//p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><!--unterminated',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><!---><p>a</p><!--->--><p>b</p><!--x--!></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="absolute left-0 top-0 w-10 h-10 w-[300px]">dup</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><plaintext><p>all text</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p\tclass="a"\nid=b/>slash</p><p/ x>y</p><p "q">z</p></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden" data-slide-title=" Spaced &amp; Title "><h2>Heading <b>bold</b></h2></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><h3>\x1cctrl\x1fwords\u00a0nbsp\u2003em</h3></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><div class="absolute left-2.5 top-1.5 w-full h-12">frac</div></section>',
    '<section class="relative h-[720px] w-[1280px] overflow-hidden"><p>emoji 😀 &#x1F600; 日本語</p></section>',
]

out = {
    "unescape": [[s, html.unescape(s)] for s in ENTITIES],
    "html": [
        {
            "input": h,
            "events": events(h, False),
            "events_closed": events(h, True),
            "inspect": inspect_smart_slide_layout(h),
            "counts": counts(h),
            "normalize": normalize(h),
        }
        for h in HTMLS
    ],
}
path = ROOT / "crates/presenton-server/tests/fixtures/smart_html.json"
path.write_text(json.dumps(out, ensure_ascii=False, indent=1) + "\n")
print(f"wrote {path}")
