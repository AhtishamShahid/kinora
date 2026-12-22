#!/usr/bin/env python3
"""Record the LLM requests and outputs of the old stack's web search query generation.

Runs `generate_web_search_query` and `generate_web_search_query_with_objective`
(utils/llm_calls/generate_web_search_query.py) with an OpenAI-compatible `custom`
provider that points at a local capture server. The server answers every chat
completion with a canned structured reply and records the request body. No third-party
host is contacted.

Usage: <python3.11 venv> -I tools/generation/capture_web_search_query.py <upstream servers/fastapi dir>
Writes crates/presenton-server/tests/fixtures/web_search_query.json.
"""
import asyncio
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, sys.argv[1])

from aiohttp import web  # noqa: E402

REPLIES = [
    {"query": "  latest   AI trends\n2026 " + "w" * 250, "objective": " Find\tfacts  " + "o" * 1100},
    {"query": "   ", "objective": "x"},
    {"query": "plain query"},
]

CASES = [
    ("AI in healthcare & \u00e9t\u00e9", "Keep it short", False),
    ("AI in healthcare & \u00e9t\u00e9", None, True),
    ("Quarterly results", "", True),
]


async def main():
    requests = []
    reply = {"content": "{}"}

    async def handle(request):
        body = await request.json()
        requests.append({"path": request.path, "body": body})
        if body.get("stream"):
            resp = web.StreamResponse(headers={"Content-Type": "text/event-stream"})
            await resp.prepare(request)
            for delta in ({"role": "assistant", "content": reply["content"]}, {}):
                chunk = {
                    "id": "chatcmpl-1",
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": body.get("model"),
                    "choices": [{"index": 0, "delta": delta, "finish_reason": None if delta else "stop"}],
                }
                await resp.write(b"data: " + json.dumps(chunk).encode() + b"\n\n")
            await resp.write(b"data: [DONE]\n\n")
            await resp.write_eof()
            return resp
        return web.json_response({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "created": 0,
            "model": body.get("model"),
            "choices": [{"index": 0, "message": {"role": "assistant", "content": reply["content"]}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        })

    app = web.Application()
    app.router.add_route("*", "/{tail:.*}", handle)
    runner = web.AppRunner(app)
    await runner.setup()
    site = web.TCPSite(runner, "127.0.0.1", 0)
    await site.start()
    port = site._server.sockets[0].getsockname()[1]

    env = {
        "LLM": "custom",
        "CUSTOM_LLM_URL": "http://127.0.0.1:%d/v1" % port,
        "CUSTOM_LLM_API_KEY": "x",
        "CUSTOM_MODEL": "mock-model",
        "WEB_GROUNDING": "false",
    }
    os.environ.update(env)
    from services.configured_llm import resolve_configured_llm  # noqa: E402
    from utils.llm_calls.generate_web_search_query import (  # noqa: E402
        generate_web_search_query,
        generate_web_search_query_with_objective,
    )

    out = []
    for (content, instructions, with_objective), canned in zip(CASES, REPLIES):
        reply["content"] = json.dumps(canned)
        requests.clear()
        resolved = resolve_configured_llm()
        if with_objective:
            result = list(await generate_web_search_query_with_objective(resolved.client, resolved.model, content, instructions))
        else:
            result = [await generate_web_search_query(resolved.client, resolved.model, content, instructions), None]
        out.append({
            "content": content,
            "instructions": instructions,
            "with_objective": with_objective,
            "reply": canned,
            "requests": list(requests),
            "result": result,
        })
    await runner.cleanup()
    fixture = {"env": {k: v for k, v in env.items() if k != "CUSTOM_LLM_URL"}, "cases": out}
    target = ROOT / "crates/presenton-server/tests/fixtures/web_search_query.json"
    target.write_text(json.dumps(fixture, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {target} ({len(out)} cases)")


asyncio.run(main())
