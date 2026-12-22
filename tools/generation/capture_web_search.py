#!/usr/bin/env python3
"""Record what the old stack's utils/web_search.py sends and returns, provider by provider.

Every outbound aiohttp request is rewritten, like the new stack's outbound hook,
from `https://<host>/<path>` to `<capture server>/<host>/<path>`. A local capture
server answers each case with a canned response and records the request it got
(method, path and query, the headers that matter, the raw body). For each case this
records the request, the outcome of `search_web` (results or the raised error) and
`format_web_search_context(results)`. The pure helpers (query building, text
cleaning, linked URLs, SearXNG URLs, result limits, Keenable context) are recorded too.
No third-party host is contacted.

Usage: <python3.11 venv> -I tools/generation/capture_web_search.py <upstream servers/fastapi dir>
Writes crates/presenton-server/tests/fixtures/web_search.json.
"""
import asyncio
import json
import os
import sys
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, sys.argv[1])

import aiohttp  # noqa: E402
from aiohttp import web  # noqa: E402
from fastapi import HTTPException  # noqa: E402

from utils import web_search as ws  # noqa: E402
from utils.get_env import use_environment_snapshot  # noqa: E402

HEADERS = [
    "user-agent",
    "content-type",
    "authorization",
    "x-api-key",
    "x-subscription-token",
    "x-keenable-title",
    "x-keenable-session-id",
    "x-keenable-client-model",
    "x-tf-client-name",
]

TRICKY = "Q3 &amp; AI \u00e9t\u00e9 \"quoted\" it's 50% +plus a/b?c:d@e!f$g(h)*i,j;k=l&m#n<o>p[q]r{s}t|u^v`w~x\\y \u4e2d\u6587 \U0001F600"

ITEMS = [
    {"title": "First &amp; best", "url": "https://a.example/1", "content": "See [the docs](https://docs.example/x) and https://raw.example/y [1] [2, 3] [4-6] www.foo.bar end"},
    {"title": "", "url": "https://skip.example"},
    {"title": "No url"},
    {"title": 42, "url": "https://num.example", "content": None},
    {"title": "Multi\n\tline\u2003title\x1cX", "url": "https://c.example/3", "content": "a&nbsp;b &lt;tag&gt; &#x1F600; &notit; &amp"},
    {"title": True, "url": ["list", 1], "content": {"k": "v"}},
    {"title": "Sixth", "url": "https://f.example/6", "content": "six"},
]


def provider_payloads(provider):
    snippet_key = {
        "searxng": "content",
        "tavily": "content",
        "brave": "description",
        "serper": "snippet",
        "firecrawl": "description",
        "tinyfish": "snippet",
        "keenable": "snippet",
        "exa": "summary",
    }[provider]
    url_key = "link" if provider == "serper" else "url"

    def items():
        out = []
        for it in ITEMS:
            new = {}
            for k, v in it.items():
                new[{"content": snippet_key, "url": url_key}.get(k, k)] = v
            out.append(new)
        return out

    if provider == "brave":
        return {"web": {"results": items()}}
    if provider == "serper":
        return {"organic": items()}
    if provider == "firecrawl":
        return {"success": True, "data": {"web": items()}}
    return {"results": items()}


EXA_EXTRA = {
    "results": [
        {"title": "H", "url": "https://h.example", "highlights": ["one &amp;", 2, None], "summary": "ignored"},
        {"title": "E", "url": "https://e.example", "highlights": [], "summary": "", "text": "from text"},
        {"title": "S", "url": "https://s.example", "summary": "the summary"},
        {"title": "N", "url": "https://n.example"},
    ]
}

KEENABLE_EXTRA = {
    "results": [
        {"title": "K1", "url": "https://k.example/1", "snippet": "", "description": "from description"},
        {"title": "K2", "url": "https://k.example/2", "snippet": "snip"},
    ]
}

PROVIDER_ENV = {
    "searxng": {"SEARXNG_BASE_URL": "http://searx.local:8080/base/"},
    "tavily": {"TAVILY_API_KEY": " tv-key "},
    "exa": {"EXA_API_KEY": "exa-key"},
    "brave": {"BRAVE_SEARCH_API_KEY": "brave-key"},
    "keenable": {},
    "serper": {"SERPER_API_KEY": "serper-key"},
    "firecrawl": {"FIRECRAWL_API_KEY": "fc-key"},
    "tinyfish": {"TINYFISH_API_KEY": "tf-key"},
}


def json_resp(payload, status=200):
    return {"status": status, "body": json.dumps(payload)}


def build_cases():
    cases = []
    for provider, env in PROVIDER_ENV.items():
        base_env = {"WEB_SEARCH_PROVIDER": provider, **env}
        cases.append({"name": f"{provider}-basic", "env": base_env, "query": TRICKY, "response": json_resp(provider_payloads(provider))})
        cases.append({"name": f"{provider}-limit3", "env": {**base_env, "WEB_SEARCH_MAX_RESULTS": "3"}, "query": "short query", "response": json_resp(provider_payloads(provider))})
        cases.append({"name": f"{provider}-error401", "env": base_env, "query": "q", "response": {"status": 401, "body": "denied " + "x" * 700}})
        cases.append({"name": f"{provider}-badjson", "env": base_env, "query": "q", "response": {"status": 200, "body": "{not json"}})
        cases.append({"name": f"{provider}-empty", "env": base_env, "query": "q", "response": {"status": 200, "body": ""}})
        cases.append({"name": f"{provider}-list", "env": base_env, "query": "q", "response": json_resp([1, 2])})
        cases.append({"name": f"{provider}-nokey", "env": {"WEB_SEARCH_PROVIDER": provider}, "query": "q", "response": json_resp({})})
    cases.append({"name": "exa-highlights", "env": {"WEB_SEARCH_PROVIDER": "exa", "EXA_API_KEY": "k"}, "query": "q", "response": json_resp(EXA_EXTRA)})
    cases.append({"name": "keenable-extra", "env": {"WEB_SEARCH_PROVIDER": "keenable"}, "query": "q", "response": json_resp(KEENABLE_EXTRA)})
    cases.append({"name": "keenable-key", "env": {"WEB_SEARCH_PROVIDER": "keenable"}, "keenable_api_key": " kn-key ", "query": "q", "response": json_resp(KEENABLE_EXTRA)})
    ctx_env = {"WEB_SEARCH_PROVIDER": "keenable", "KEENABLE_SEND_CONTEXT": " Yes "}
    cases.append({
        "name": "keenable-context",
        "env": ctx_env,
        "query": "q",
        "objective": "  Find &amp; list\n facts " + "o" * 1200,
        "session_id": "123e4567-e89b-12d3-a456-426614174000",
        "client_model": "mock-model",
        "response": json_resp(KEENABLE_EXTRA),
    })
    cases.append({
        "name": "keenable-context-invalid",
        "env": ctx_env,
        "query": "q",
        "objective": "   ",
        "session_id": "short",
        "client_model": "bad model!",
        "response": json_resp(KEENABLE_EXTRA),
    })
    cases.append({
        "name": "keenable-context-off",
        "env": {"WEB_SEARCH_PROVIDER": "keenable", "KEENABLE_SEND_CONTEXT": "maybe"},
        "query": "q",
        "objective": "obj",
        "session_id": "123e4567-e89b-12d3-a456-426614174000",
        "client_model": "m",
        "response": json_resp(KEENABLE_EXTRA),
    })
    for name, payload in [
        ("brave-web-null", {"web": None}),
        ("brave-web-list", {"web": []}),
        ("brave-results-str", {"web": {"results": ""}}),
        ("tavily-results-null", {"results": None}),
        ("tavily-results-dict", {"results": {"a": 1}}),
        ("tavily-item-str", {"results": ["x"]}),
        ("tavily-item-str-beyond-limit", {"results": [{"title": "t", "url": "u"}] * 5 + ["x"]}),
        ("firecrawl-data-list", {"data": [1]}),
        ("firecrawl-web-missing", {"data": {}}),
    ]:
        provider = name.split("-")[0]
        cases.append({"name": name, "env": {"WEB_SEARCH_PROVIDER": provider, **PROVIDER_ENV[provider]}, "query": "q", "response": json_resp(payload)})
    for value in ["auto", "native", " NATIVE ", "bogus", "  ", ""]:
        cases.append({"name": f"route-{value!r}", "env": {"WEB_SEARCH_PROVIDER": value}, "query": "q", "response": json_resp({})})
    cases.append({"name": "empty-query", "env": {"WEB_SEARCH_PROVIDER": "tavily"}, "query": " &nbsp; \n", "response": json_resp({})})
    for i, url in enumerate(["searx.local", "http://searx.local/search", "http://u:p@searx.local:81/a;b/c;d?x=1#f", "HTTP://searx.local//", "https://searx.local/search/"]):
        cases.append({"name": f"searxng-url-{i}", "env": {"WEB_SEARCH_PROVIDER": "searxng", "SEARXNG_BASE_URL": url}, "query": "q", "response": json_resp({"results": []})})
    return cases


class Capture:
    def __init__(self):
        self.response = {"status": 200, "body": "{}"}
        self.requests = []

    async def handle(self, request):
        body = await request.read()
        self.requests.append({
            "method": request.method,
            "path": request.raw_path,
            "headers": {h: request.headers[h] for h in HEADERS if h in request.headers},
            "body": body.decode("utf-8"),
        })
        return web.Response(status=self.response["status"], body=self.response["body"].encode("utf-8"))


async def main():
    capture = Capture()
    app = web.Application()
    app.router.add_route("*", "/{tail:.*}", capture.handle)
    runner = web.AppRunner(app)
    await runner.setup()
    site = web.TCPSite(runner, "127.0.0.1", 0)
    await site.start()
    port = site._server.sockets[0].getsockname()[1]
    base = f"http://127.0.0.1:{port}"

    original = aiohttp.ClientSession._request

    def rewrite(url):
        parts = urlsplit(str(url))
        if not parts.netloc:
            return url
        host = parts.hostname or ""
        tail = url.split(parts.netloc, 1)[1] if parts.netloc else ""
        return f"{base}/{host}{tail}"

    async def patched(self, method, str_or_url, **kwargs):
        return await original(self, method, rewrite(str(str_or_url)), **kwargs)

    aiohttp.ClientSession._request = patched

    out_cases = []
    for case in build_cases():
        capture.response = case["response"]
        capture.requests = []
        if case.get("keenable_api_key") is not None:
            os.environ["KEENABLE_API_KEY"] = case["keenable_api_key"]
        else:
            os.environ.pop("KEENABLE_API_KEY", None)
        with use_environment_snapshot(case["env"]):
            try:
                results = await ws.search_web(
                    case["query"],
                    objective=case.get("objective"),
                    session_id=case.get("session_id"),
                    client_model=case.get("client_model"),
                )
                outcome = {"results": [{"title": r.title, "url": r.url, "snippet": r.snippet} for r in results]}
                context = ws.format_web_search_context(results)
            except HTTPException as exc:
                outcome = {"status": exc.status_code, "detail": exc.detail}
                context = ""
            except Exception as exc:  # noqa: BLE001
                outcome = {"error": type(exc).__name__}
                context = ""
        out_cases.append({**case, "requests": capture.requests, "outcome": outcome, "context": context})
    os.environ.pop("KEENABLE_API_KEY", None)
    aiohttp.ClientSession._request = original
    await runner.cleanup()

    texts = [
        TRICKY,
        "Read [this](https://x.example/a) and [that](http://y.example/b?c=d) plus www.z.example/p.",
        "Facts [1] [12, 13] [1 - 3] [a] [1,] end [2]",
        "\u00a0 spaced\u2003out \x1c sep &amp;amp; ",
        "",
    ]
    contents = [
        ("AI in 2026", None),
        ("  multi \n line ", "use   &amp; notes"),
        ("", "only instructions"),
        ("x" * 600, None),
        (TRICKY, "be brief"),
    ]
    link_inputs = [
        "see https://a.com/x. and (https://b.com/y), https://a.com/x! http://c.d e https://f.g",
        "HTTPS://UP.example/Path?q=1&r=[2] <https://angle.example/>\"https://q.example\"'https://s.example'",
        "no links here",
        "https://one.example/,,, https://two.example/;:!? https://three.example https://four.example",
    ]
    max_results = ["", "3", " 7 ", "0", "-4", "99", "abc", "1_0", "+2", "2.5", "\u0663", None]
    helpers = {
        "clean_outline_web_text": [[t, ws._clean_outline_web_text(t)] for t in texts],
        "clean_text": [[t, ws._clean_text(t)] for t in texts],
        "build_web_search_query": [[c, i, ws.build_web_search_query(c, i)] for c, i in contents],
        "find_linked_urls": [[t, ws.find_linked_urls(t)] for t in link_inputs],
        "max_results": [],
    }
    for value in max_results:
        env = {} if value is None else {"WEB_SEARCH_MAX_RESULTS": value}
        with use_environment_snapshot(env):
            helpers["max_results"].append([value, ws._get_max_results()])

    fixture = {"cases": out_cases, "helpers": helpers}
    target = ROOT / "crates/presenton-server/tests/fixtures/web_search.json"
    target.write_text(json.dumps(fixture, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {target} ({len(out_cases)} cases)")


asyncio.run(main())
