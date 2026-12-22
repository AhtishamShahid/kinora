#!/usr/bin/env python3
"""Record what WebRouter's keyless search and extract send and return, for the Rust port.

Presenton calls WebRouter (PyPI ``webrouter``, ``web_router``) in exactly two ways,
``AsyncWebRouter(use_environment=False).search(query, max_results=limit, timeout=15,
data_apis=False)`` and ``.extract(urls, timeout=20, data_apis=False)``. This runs both
against a corpus of canned backend answers and records, per case, every request
WebRouter sent and what came back.

No third-party host is contacted: every request httpx sends (WebRouter's own
clients, the Nimble and Tavily SDKs) is rewritten, like the Rust stack's outbound
hook, from ``https://<host>/<path>`` to ``<capture server>/<host>/<path>``, and the
local capture server answers from the case's rules. A rule matches on host and path,
and optionally on a substring of the query string plus body (``match``); it answers
``status``/``headers``/``body`` after ``delay`` seconds. No rule matched is a 599.

Also records the pure helpers (markdown titles, snippets, URL matching, error pages,
``_is_public_url`` on literal addresses) over a list of inputs.

Usage: <python3.11 venv> -I tools/webrouter/capture.py <upstream servers/fastapi dir>
Writes crates/presenton-server/tests/fixtures/webrouter.json.
"""
import asyncio
import json
import logging
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, sys.argv[1])

import httpx  # noqa: E402
from aiohttp import web  # noqa: E402

from utils import web_search as ws  # noqa: E402
from web_router import AsyncWebRouter  # noqa: E402
from web_router.providers import _title_markdown, _url_match  # noqa: E402
from web_router.providers._error_pages import junk, not_the_page  # noqa: E402
from web_router.providers._extract_title import page_title  # noqa: E402
from web_router.snippet import as_snippet  # noqa: E402
from web_router.types import ExtractedDocument  # noqa: E402

SKIP_HEADERS = {"host", "connection", "accept-encoding", "content-length"}
STATE = {"rules": [], "requests": [], "base": "", "hops": []}


class Hops(logging.Handler):
    """Each ``auto`` hop as the chain logs it: the member, and how it ended (``ok`` or the failure's kind)."""

    def emit(self, record):
        args = record.args
        if record.msg.endswith("answered in %.3fs%s"):
            STATE["hops"].append([args[0], args[1], "ok", None])
        elif record.msg.startswith("auto %s: %s failed"):
            STATE["hops"].append([args[0], args[1], args[2], args[3]])


_hop_logger = logging.getLogger("web_router.providers._hop")
_hop_logger.setLevel(logging.DEBUG)
_hop_logger.addHandler(Hops())
_hop_logger.propagate = False


def masked(text):
    """Values that depend on the clock: the deadline-clamped timeouts."""
    return re.sub(r'"timeout": [0-9.e-]+', '"timeout": "<T>"', text)


async def handler(request):
    body = await request.read()
    path = request.raw_path
    headers = {k.lower(): v for k, v in request.headers.items() if k.lower() not in SKIP_HEADERS}
    if "x-stainless-read-timeout" in headers:
        headers["x-stainless-read-timeout"] = "<T>"
    STATE["requests"].append(
        {"method": request.method, "path": path, "headers": headers, "body": masked(body.decode("utf-8", "replace"))}
    )
    host_path, _, query = path.partition("?")
    haystack = query + "\n" + body.decode("utf-8", "replace")
    for rule in STATE["rules"]:
        if rule["at"] != host_path:
            continue
        if "match" in rule and rule["match"] not in haystack:
            continue
        reply = rule["reply"]
        if reply.get("delay"):
            await asyncio.sleep(reply["delay"])
        raw = bytes.fromhex(reply["body_hex"]) if "body_hex" in reply else reply.get("body", "").encode()
        return web.Response(status=reply.get("status", 200), body=raw, headers=reply.get("headers", {}))
    return web.Response(status=599, text="no rule")


_send = httpx.AsyncHTTPTransport.handle_async_request


async def redirected(self, request):
    url = request.url
    request.url = httpx.URL(f"{STATE['base']}/{url.host}{url.raw_path.decode()}")
    return await _send(self, request)


httpx.AsyncHTTPTransport.handle_async_request = redirected


def js(value):
    return {"headers": {"Content-Type": "application/json"}, "body": json.dumps(value)}


def sse(payload, *, raw_text=None, pre=""):
    """An MCP reply: the tool's text content in a JSON-RPC result, as an event stream."""
    text = raw_text if raw_text is not None else json.dumps(payload)
    msg = {"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": text}]}}
    return {"headers": {"Content-Type": "text/event-stream"}, "body": f"{pre}event: message\ndata: {json.dumps(msg)}\n\n"}


def rule(at, reply, match=None):
    r = {"at": at, "reply": reply}
    if match is not None:
        r["match"] = match
    return r


NIMBLE_S = "/sdk.nimbleway.com/v2/search"
TAVILY_S = "/api.tavily.com/search"
YOU_S = "/api.you.com/mcp"
EXA_S = "/mcp.exa.ai/mcp"
PAR_S = "/search.parallel.ai/mcp"
KEEN_S = "/api.keenable.ai/v1/search/public"
NIMBLE_E = "/sdk.nimbleway.com/v2/extract"
TAVILY_E = "/api.tavily.com/extract"
JINA_E = "/r.jina.ai/"
FIRE_E = "/api.firecrawl.dev/v2/scrape"
KEEN_E = "/api.keenable.ai/v1/fetch/public"

LONG = ("Lorem ipsum dolor sit amet, consectetur adipiscing elit. " * 12).strip()
UNI = "Caf\u00e9 \u4e2d\u6587 \U0001F600 &amp; <b>bold</b> \u2028line"


def nimble_hit(i, **over):
    hit = {
        "url": f"https://n{i}.example/page",
        "title": f"Nimble {i}",
        "description": f"desc {i}",
        "content": f"content {i}",
        "metadata": {"country": "US", "entity_type": "OrganicResult", "locale": "en", "position": i},
    }
    hit.update(over)
    return hit


def fail(status=500, body="boom"):
    return {"status": status, "body": body}


SEARCH_CASES = [
    ("nimble_ok", [rule(NIMBLE_S, js({"results": [
        nimble_hit(1),
        nimble_hit(2, description="", content=LONG),
        nimble_hit(3, description=LONG + " " + LONG, additional_data={"publish_date": "2026-01-02"}),
        nimble_hit(4, title=UNI, description=UNI),
        nimble_hit(5, title="", url="https://n5.example"),
        nimble_hit(6),
    ], "answer": None, "request_id": "r1"}))]),
    ("nimble_500_tavily_ok", [rule(NIMBLE_S, fail()), rule(TAVILY_S, js({"query": "q", "results": [
        {"url": "https://t1.example", "title": "T1", "content": "snippet one", "score": 0.9, "raw_content": None},
        {"url": "https://t2.example", "title": "T2", "content": "", "score": 0.5, "raw_content": "full body"},
        {"url": "https://t3.example", "title": None, "content": LONG + LONG, "score": 1},
    ], "answer": None, "response_time": 1.2, "request_id": "abc"}))]),
    ("throttled_then_you_mcp", [rule(NIMBLE_S, fail(429, '{"error":"quota"}')), rule(TAVILY_S, fail(432, '{"detail":{"error":"plan limit"}}')),
        rule(YOU_S, sse({"results": {"web": [
            {"url": "https://y1.example", "title": "Y1", "description": "yd1", "snippets": ["s1", "s2"]},
            {"url": "https://y2.example", "title": "Y2", "description": "", "snippets": []},
        ], "news": [{"url": "https://y3.example", "title": "News", "description": "nd", "contents": {"markdown": "md body"}}]},
            "metadata": {"search_uuid": "u"}}))]),
    ("empties_then_parallel", [rule(NIMBLE_S, js({"results": [], "answer": None})), rule(TAVILY_S, js({"results": []})),
        rule(YOU_S, sse(None, raw_text='{"results": {"web": []}} No results for x. Issue a new query')),
        rule(EXA_S, sse({"results": []})),
        rule(PAR_S, sse({"search_id": "s", "results": [
            {"url": f"https://p{i}.example", "title": f"P{i}", "excerpts": ["", f"excerpt {i}", "more"] if i % 2 else []}
            for i in range(8)]}))]),
    ("all_empty_held", [rule(NIMBLE_S, js({"results": []})), rule(TAVILY_S, js({"results": [], "answer": "  "})),
        rule(YOU_S, sse({"results": {}})), rule(EXA_S, sse({"results": [{"title": "no url"}]})),
        rule(PAR_S, sse({"results": []})), rule(KEEN_S, js({"results": []}))]),
    ("all_fail", [rule(NIMBLE_S, fail(503)), rule(TAVILY_S, fail(500)), rule(YOU_S, fail(502)),
        rule(EXA_S, fail(500)), rule(PAR_S, fail(500)), rule(KEEN_S, fail(500))]),
    ("mcp_errors_keenable", [rule(NIMBLE_S, fail(401, '{"message":"no key"}')), rule(TAVILY_S, fail(401, '{"detail":{"error":"x"}}')),
        rule(YOU_S, {"headers": {"Content-Type": "application/json"},
                     "body": json.dumps({"jsonrpc": "2.0", "id": 1, "error": {"code": -32000, "message": "Rate limit exceeded"}})}),
        rule(EXA_S, {"headers": {"Content-Type": "text/event-stream"},
                     "body": 'data: {"jsonrpc":"2.0","method":"notifications/progress"}\n\ndata: ' + json.dumps(
                         {"jsonrpc": "2.0", "id": 1, "result": {"isError": True, "content": [{"type": "text", "text": "free tier limit"}]}}) + "\n\n"}),
        rule(PAR_S, {"headers": {"Content-Type": "text/event-stream"}, "body": "data: not json\n\n"}),
        rule(KEEN_S, js({"results": [
            {"url": "https://k1.example", "title": "K1", "description": "", "snippet": "snip " + LONG, "published_at": 1700000000},
            {"url": "https://k2.example", "title": "K2", "description": "kd", "snippet": "", "published_at": "2025-01-01"},
        ]}))]),
    ("exa_mcp_ok", [rule(NIMBLE_S, fail(500)), rule(TAVILY_S, fail(500)), rule(YOU_S, fail(500)),
        rule(EXA_S, {"headers": {"Content-Type": "application/json"}, "body": json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"content": [
            {"type": "text", "text": json.dumps({"requestId": "e", "results": [
                {"url": "https://e1.example", "title": "E1", "text": "full text", "highlights": ["h1", "h2"], "publishedDate": "2024-05-05", "score": 0.3},
                {"url": "https://e2.example", "title": "E2", "summary": "a summary", "text": ""},
                {"url": "https://e3.example", "title": "E3", "text": LONG},
            ]})}]}})})]),
    ("nimble_target_stops", [rule(NIMBLE_S, fail(400, '{"error":"Invalid URL in request"}')), rule(TAVILY_S, js({"results": [
        {"url": "https://t1.example", "title": "T1", "content": "c"}]}))]),
    ("nimble_local_stops", [rule(NIMBLE_S, js({"results": "abc"})), rule(TAVILY_S, js({"results": [
        {"url": "https://t1.example", "title": "T1", "content": "c"}]}))]),
    ("nimble_redirect", [rule(NIMBLE_S, {"status": 302, "headers": {"Location": "https://elsewhere.example/"}, "body": ""}),
        rule(TAVILY_S, js({"results": [{"url": "https://t1.example", "title": "T1", "content": "c"}]}))]),
    ("nimble_not_json", [rule(NIMBLE_S, {"headers": {"Content-Type": "text/html"}, "body": "<html>oops</html>"}),
        rule(TAVILY_S, {"headers": {"Content-Type": "application/json"}, "body": "not json"}),
        rule(YOU_S, sse({"results": {"web": [{"url": "https://y1.example", "title": "Y1", "description": "d"}]}}))]),
    ("tavily_bad_types", [rule(NIMBLE_S, fail(500)), rule(TAVILY_S, js({"results": [{"url": 5, "title": "T", "content": "c"}]})),
        rule(YOU_S, sse({"results": {"web": [{"url": "https://y1.example", "title": "Y1", "description": "d", "page_age": "2024"}]}}))]),
    ("latin1_sse", [rule(NIMBLE_S, fail(500)), rule(TAVILY_S, fail(500)),
        rule(YOU_S, {"headers": {"Content-Type": "text/event-stream; charset=iso-8859-1"},
                     "body_hex": ("data: " + json.dumps({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": json.dumps(
                         {"results": {"web": [{"url": "https://y1.example", "title": "Y\u00e9", "description": "d\u00e9"}]}}, ensure_ascii=False)}]}},
                         ensure_ascii=False) + "\n\n").encode("latin-1").hex()})]),
    ("unicode_query", [rule(NIMBLE_S, js({"results": [nimble_hit(1)]}))]),
    ("hop_timeout", [rule(NIMBLE_S, {**js({"results": [nimble_hit(1)]}), "delay": 4}),
        rule(TAVILY_S, js({"results": [{"url": "https://t1.example", "title": "T1", "content": "c"}]})),
        rule(YOU_S, sse({"results": {"web": [{"url": "https://y1.example", "title": "Y1", "description": "d"}]}}))]),
]

SEARCH_ARGS = {
    "unicode_query": {"query": "caf\u00e9 \u4e2d\u6587 \"q\" \U0001F600", "limit": 3},
    "hop_timeout": {"query": "slow", "limit": 5, "timeout": 6},
    "empties_then_parallel": {"query": "rust programming", "limit": 3},
}


def nimble_page(url, markdown, status="success", code=200, **over):
    page = {"url": url, "status": status, "status_code": code, "task_id": "t", "data": {"markdown": markdown}, "metadata": {"x": 1}}
    page.update(over)
    return js(page)


A, B, C = "https://a.example/one", "https://b.example/two", "https://c.example/three"
ARTICLE = "# The Title\n\nSome article text that is long enough to not be near empty for sure, really.\n\n" + LONG

EXTRACT_CASES = [
    ("nimble_ok", [A, B], [rule(NIMBLE_E, nimble_page(A, ARTICLE), A), rule(NIMBLE_E, nimble_page(B, "No heading here.\n\n" + LONG), B)]),
    ("nimble_partial_tavily", [A, B], [rule(NIMBLE_E, nimble_page(A, ARTICLE), A),
        rule(NIMBLE_E, nimble_page(B, None, status="failed", code=None, warnings=["blocked"]), B),
        rule(TAVILY_E, js({"results": [{"url": B, "title": "Tavily B", "raw_content": "B body " + LONG}], "failed_results": []}))]),
    ("throttled_to_jina", [A, B, C], [rule(NIMBLE_E, fail(429, '{"message":"daily cap"}')),
        rule(TAVILY_E, js({"results": [{"url": A, "raw_content": "Setext Title\n===\n\n" + LONG}], "failed_results": [{"url": B, "error": "timeout"}]})),
        rule(JINA_E, js({"code": 200, "data": {"title": "Jina B", "url": B + "/", "content": "B via jina " + LONG}}), B),
        rule(JINA_E, js({"code": 200, "data": {"title": "Jina C", "url": C, "content": "C via jina " + LONG, "publishedTime": "x"}}), C)]),
    ("gone_and_challenge", [A, B], [rule(NIMBLE_E, nimble_page(A, "Not found", code=404), A),
        rule(NIMBLE_E, nimble_page(B, "# Just a moment...\n\nChecking your browser before accessing b.example."), B),
        rule(TAVILY_E, js({"results": [{"url": B, "title": "Real B", "raw_content": "Real B " + LONG}]}))]),
    ("off_site_held", [A], [rule(NIMBLE_E, nimble_page("https://ads.other.example/landing", "Landing page " + LONG), A),
        rule(TAVILY_E, fail(500)), rule(JINA_E, fail(500)), rule(FIRE_E, fail(500)), rule(KEEN_E, fail(500))]),
    ("tracking_pixel", [A], [rule(NIMBLE_E, nimble_page(A, "A 1x1 transparent gif")),
        rule(TAVILY_E, js({"results": [{"url": A, "title": "", "raw_content": "## Sub\n\nReal content " + LONG}]}))]),
    ("near_empty_kept", [A], [rule(NIMBLE_E, nimble_page(A, "Loading..."))]),
    ("all_fail", [A, B], [rule(NIMBLE_E, fail(500)), rule(TAVILY_E, fail(500)), rule(JINA_E, fail(500)),
        rule(FIRE_E, js({"success": False, "error": "nope"})), rule(KEEN_E, js({"message": "no content"}))]),
    ("firecrawl_keenable", [A, B], [rule(NIMBLE_E, fail(503)), rule(TAVILY_E, fail(503)), rule(JINA_E, fail(503)),
        rule(FIRE_E, js({"success": True, "data": {"markdown": "Fire A " + LONG, "metadata": {"title": "Fire A", "sourceURL": A, "statusCode": 200}}}), A),
        rule(FIRE_E, js({"success": False, "warning": "blocked"}), B),
        rule(KEEN_E, js({"url": B, "title": "Keen B", "content": "Keen B " + LONG, "published_at": 1}), "b.example")]),
    ("blank_falls_through", [A], [rule(NIMBLE_E, nimble_page(A, "   ")), rule(TAVILY_E, js({"results": [{"url": A, "raw_content": "  "}]})),
        rule(JINA_E, js({"data": {"url": A, "content": ""}})), rule(FIRE_E, js({"success": True, "data": {"markdown": "", "metadata": {}}})),
        rule(KEEN_E, js({"url": A, "content": ""}))]),
    ("echo_variants", ["https://A.example/x/", "https://b.example/y#frag"], [
        rule(NIMBLE_E, nimble_page("https://a.example/x", "# A\n\n" + LONG), "A.example"),
        rule(NIMBLE_E, nimble_page("https://b.example/y", "# B\n\n" + LONG), "b.example")]),
    ("login_wall", [A], [rule(NIMBLE_E, nimble_page("https://a.example/authwall?x=1", "Sign in " + LONG)),
        rule(TAVILY_E, js({"results": [], "failed_results": [{"url": A, "error": "Could not resolve host"}]}))]),
    ("titles", [A, B, C], [
        rule(NIMBLE_E, nimble_page(A, "```\n# not a title\n```\n\n#   **Bold** _title_ [link](http://x) `code` ##\n\n" + LONG), A),
        rule(NIMBLE_E, nimble_page(B, "Intro line\n\n## H2 first\n\n# Real &amp; H1\n" + LONG), B),
        rule(NIMBLE_E, nimble_page(C, "Plain\n---\nNo title " + LONG), C)]),
    ("nimble_timeout_hop", [A], [rule(NIMBLE_E, {**nimble_page(A, "# Slow\n\n" + LONG), "delay": 4}),
        rule(TAVILY_E, js({"results": [{"url": A, "title": "Fast", "raw_content": "Fast body " + LONG}]}))]),
    ("unicode_pages", [A], [rule(NIMBLE_E, {"headers": {"Content-Type": "application/json; charset=utf-8"},
        "body": json.dumps({"url": A, "status": "success", "status_code": 200.0, "data": {"markdown": "# Caf\u00e9 \u2028 \U0001F600\n\n\u00df " + LONG}}, ensure_ascii=False)})]),
]

EXTRACT_ARGS = {"nimble_timeout_hop": {"timeout": 6}}


async def run_search(name, rules, args):
    STATE["rules"], STATE["requests"], STATE["hops"] = rules, [], []
    query, limit, timeout = args.get("query", "rust programming"), args.get("limit", 5), args.get("timeout", 15)
    try:
        async with AsyncWebRouter(use_environment=False) as router:
            response = await router.search(query, max_results=limit, timeout=timeout, data_apis=False)
        results = [{"title": r.title, "url": r.url, "description": r.description, "content": r.content} for r in response.results]
        presenton = [
            {"title": ws._clean_text(r.title), "url": str(r.url or ""), "snippet": ws._clean_text(r.description or r.content)}
            for r in (response.results or [])[:limit]
            if r.title and r.url
        ]
        outcome = {"results": results, "presenton": presenton}
    except Exception as exc:  # noqa: BLE001
        outcome = {"error": type(exc).__name__, "kind": getattr(exc, "kind", None)}
    return {"name": name, "op": "search", "query": query, "limit": limit, "timeout": timeout, "rules": rules,
            "requests": sorted(STATE["requests"], key=json.dumps), "hops": STATE["hops"], "outcome": outcome}


async def run_extract(name, urls, rules, args):
    STATE["rules"], STATE["requests"], STATE["hops"] = rules, [], []
    timeout = args.get("timeout", 20)
    try:
        async with AsyncWebRouter(use_environment=False) as router:
            response = await router.extract(urls, timeout=timeout, data_apis=False)
        docs = [{"url": d.url, "title": d.title, "content": d.content} for d in response.documents]
        pages = [(d.title, d.content) for d in response.documents if d.content]
        outcome = {"documents": docs, "context": ws.format_linked_pages_context(pages)}
    except Exception as exc:  # noqa: BLE001
        outcome = {"error": type(exc).__name__, "kind": getattr(exc, "kind", None)}
    return {"name": name, "op": "extract", "urls": urls, "timeout": timeout, "rules": rules,
            "requests": sorted(STATE["requests"], key=json.dumps), "hops": STATE["hops"], "outcome": outcome}


MARKDOWN_TITLES = [
    "# Hello", "#Hello", "  # Indented", "    # code block", "# Title #", "# Title#", "# #", "#\tTab", "##  Two",
    "Setext\n===", "Setext\n---", "    Indented\n===", "\n===", "```\n# no\n```\n# yes", "~~~\n# no\n~~~~\n# yes",
    "```py\n# no\n``\n# still\n```\n# yes", "- ```\n# no\n```", "``` x`y\n# yes", "# **b** *i* __u__ _e_ snake_case_name",
    "# [link](http://x) and ![img](y.png) [ref]", "# `code *x*` \\*esc\\* \\a", "# a ** b", "# (paren) text)", "# " + "x" * 1001,
    "# Caf\u00e9 &amp; &lt;b&gt;", "# x\u2028y", "line\r\n# crlf\r\n", "# 1 * 2 * 3", "# *unclosed", "#  \n# second",
    "text\n# after text", "> # quote", "#5 not", "# trailing \\#", "Title\n=", "a\n\n===",
]

SNIPPETS = ["short", "x" * 500, "x" * 501, ("word " * 120).strip(), "a" * 499 + " b", ("\u4e2d" * 300 + " ") * 2,
            ("word\u2003" * 110), "w " * 300, " " * 600, "abc " + "z" * 600]

BARE_URLS = ["https://Example.COM/Path/", "HTTP://x.example/a/b/?q=1#frag", "https://caf\u00e9.example/caf\u00e9?q=\u00e9",
             "https://x.example/%2f%e9", "https://fa\u00df.de/", "https://user@Host.example:8080/", "https://x.example",
             "https://x.example/a b", "mailto:x@y", "https://x.example/?a=%7e"]

OWNERS = [
    [["https://a.example/1"], ["https://a.example/1"], []],
    [["https://a.example/1/"], ["https://a.example/1"], []],
    [["https://elsewhere.example/"], ["https://a.example/1"], []],
    [["https://x.example/", "https://y.example/"], ["https://a.example/1", "https://b.example/2"], []],
    [["https://b.example/2", "https://z.example/"], ["https://a.example/1", "https://b.example/2"], []],
    [["https://z.example/"], ["https://a.example/1", "https://b.example/2"], ["https://a.example/1"]],
    [["https://a.example/1"], ["https://a.example/1", "https://A.example/1/"], []],
    [["https://a.example/1/"], ["https://a.example/1", "https://A.example/1/"], []],
]

DOCS = [
    {"url": "https://a.example/", "title": "", "content": "short", "status_code": None},
    {"url": "https://a.example/", "title": "Attention Required! | Cloudflare", "content": LONG, "status_code": 200},
    {"url": "https://a.example/", "title": "Sign In | LinkedIn", "content": LONG, "status_code": None},
    {"url": "https://a.example/", "title": "Sign in with Apple: a guide", "content": LONG, "status_code": None},
    {"url": "https://a.example/", "title": "x", "content": "Please Solve The CAPTCHA " + LONG, "status_code": None},
    {"url": "https://a.example/", "title": "x", "content": "PRE\u00df & hold to confirm you are human", "status_code": None},
    {"url": "https://a.example/", "title": "x", "content": "log in to continue " + LONG * 6, "status_code": None},
    {"url": "https://a.example/", "title": "x", "content": "ok", "status_code": 503},
    {"url": "https://a.example/authwall/x", "title": "x", "content": LONG * 9, "status_code": None},
    {"url": "https://a.example/authwallx", "title": "x", "content": LONG, "status_code": None},
    {"url": "https://a.example/", "title": "Tracking pixel", "content": "", "status_code": None},
    {"url": "https://a.example/", "title": "", "content": "1 \u00d7 1 px image", "status_code": None},
]
JUNK_ASKED = ["https://a.example/", "https://www.a.example/x", "https://shop.a.co.uk/", "https://bit.ly/x", "https://b.example/", "https://localhost/"]

PUBLIC = ["https://8.8.8.8/", "http://127.0.0.1/", "http://10.0.0.1/", "http://100.64.1.1/", "http://169.254.1.1/",
          "http://192.0.0.9/", "http://192.88.99.1/", "http://[::1]/", "http://[2001:4860:4860::8888]/", "http://[fe80::1%25eth0]/",
          "http://[::ffff:8.8.8.8]/", "http://[::ffff:10.0.0.1]/", "http://[2001:db8::1]/", "http://[64:ff9b::808:808]/",
          "http://0.0.0.0/", "http://255.255.255.255/", "http://224.0.0.1/", "http://198.18.0.1/", "https://:80/", "http://[fc00::1]/",
          "http://[2002::1]/", "http://[2001::1]/", "http://[2001:4::1]/", "http://240.0.0.1/", "http://localhost/"]


async def helpers():
    out = {
        "markdown_title": [[s, page_title(ExtractedDocument(url="u", content=s, format="markdown")), _title_markdown.page_title(s)] for s in MARKDOWN_TITLES],
        "snippet": [[s, as_snippet(s)] for s in SNIPPETS],
        "bare_url": [[u, _url_match.bare_url(u)] for u in BARE_URLS],
        "owners": [[*row, _url_match.owners(*row)] for row in OWNERS],
        "not_the_page": [],
        "junk": [],
        "is_public": [],
    }
    for d in DOCS:
        doc = ExtractedDocument(format="markdown", **d)
        out["not_the_page"].append([d, not_the_page(doc)])
        out["junk"].append([d, [junk(doc, asked) for asked in JUNK_ASKED]])
    for url in PUBLIC:
        out["is_public"].append([url, await ws._is_public_url(url)])
    return out


async def main():
    app = web.Application()
    app.router.add_route("*", "/{tail:.*}", handler)
    runner = web.AppRunner(app)
    await runner.setup()
    site = web.TCPSite(runner, "127.0.0.1", 0)
    await site.start()
    STATE["base"] = f"http://127.0.0.1:{site._server.sockets[0].getsockname()[1]}"
    cases = []
    for name, rules in SEARCH_CASES:
        cases.append(await run_search(name, rules, SEARCH_ARGS.get(name, {})))
    for name, urls, rules in EXTRACT_CASES:
        cases.append(await run_extract(name, urls, rules, EXTRACT_ARGS.get(name, {})))
    fixture = {"cases": cases, "helpers": await helpers(), "skip_headers": sorted(SKIP_HEADERS)}
    await runner.cleanup()
    target = ROOT / "crates/presenton-server/tests/fixtures/webrouter.json"
    target.write_text(json.dumps(fixture, indent=1, ensure_ascii=False) + "\n")
    for case in cases:
        print(case["name"], case["op"], json.dumps(case["outcome"])[:100], len(case["requests"]), case["hops"])


asyncio.run(main())
