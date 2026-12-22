#!/usr/bin/env python3
"""Record what llmai (the Python LLM layer of the old stack) sends and returns.

For every case below this builds the llmai client exactly as Presenton does,
runs `generate` (or `list_available_models`) against a fake transport that
records each outgoing HTTP request and answers with canned responses, and
writes one fixture per case to crates/presenton-llm/tests/fixtures/. The Rust
tests replay the same inputs and must produce the same requests (method, URL,
relevant headers, JSON body incl. key order) and the same parsed results.

Usage (with the old stack's venv, which pins llmai==0.3.17 and the SDKs):
    <venv>/bin/python tools/llm/capture_fixtures.py [out_dir]

Nothing leaves the machine: httpx, botocore and google-auth transports are
patched in-process.
"""

from __future__ import annotations

import base64
import io
import json
import os
import struct
import sys
import time
import zlib
from pathlib import Path

import httpx

ROOT = Path(__file__).resolve().parents[2]
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "crates/presenton-llm/tests/fixtures"

# ---------------------------------------------------------------- transport

STATE: dict = {"responses": [], "requests": []}
KEEP_HEADERS = {
    "authorization", "x-api-key", "api-key", "x-goog-api-key", "anthropic-version",
    "anthropic-beta", "content-type", "accept", "openai-beta", "originator",
    "chatgpt-account-id", "x-opencode-session", "x-amz-date", "x-amz-security-token",
    "x-amz-content-sha256", "x-goog-user-project",
}


def _headers(items) -> dict:
    return {k.lower(): v for k, v in items if k.lower() in KEEP_HEADERS}


def _body(raw: bytes | None):
    if not raw:
        return None
    try:
        return json.loads(raw)
    except Exception:
        return raw.decode("utf-8", "replace")


def _next_response() -> dict:
    if not STATE["responses"]:
        raise RuntimeError("fixture ran out of canned responses")
    return STATE["responses"].pop(0)


def sse_bytes(events: list) -> bytes:
    out = []
    for ev in events:
        if isinstance(ev, str):  # raw line(s)
            out.append(ev + "\n\n")
            continue
        lines = []
        if ev.get("event"):
            lines.append(f"event: {ev['event']}")
        data = ev["data"]
        lines.append("data: " + (data if isinstance(data, str) else json.dumps(data)))
        out.append("\n".join(lines) + "\n\n")
    return "".join(out).encode()


def _es_header(name: str, value: str) -> bytes:
    n = name.encode()
    v = value.encode()
    return struct.pack("B", len(n)) + n + b"\x07" + struct.pack(">H", len(v)) + v


def eventstream_bytes(events: list) -> bytes:
    out = b""
    for ev in events:
        headers = (
            _es_header(":event-type", ev["event_type"])
            + _es_header(":content-type", "application/json")
            + _es_header(":message-type", ev.get("message_type", "event"))
        )
        if ev.get("message_type") == "exception":
            headers = (
                _es_header(":exception-type", ev["event_type"])
                + _es_header(":content-type", "application/json")
                + _es_header(":message-type", "exception")
            )
        payload = json.dumps(ev["payload"]).encode()
        total = 12 + len(headers) + len(payload) + 4
        prelude = struct.pack(">II", total, len(headers))
        prelude += struct.pack(">I", zlib.crc32(prelude) & 0xFFFFFFFF)
        msg = prelude + headers + payload
        msg += struct.pack(">I", zlib.crc32(msg) & 0xFFFFFFFF)
        out += msg
    return out


def response_bytes(spec: dict) -> tuple[int, dict, bytes]:
    headers = dict(spec.get("headers") or {})
    if "json" in spec:
        headers.setdefault("content-type", "application/json")
        return spec.get("status", 200), headers, json.dumps(spec["json"]).encode()
    if "sse" in spec:
        headers.setdefault("content-type", "text/event-stream")
        return spec.get("status", 200), headers, sse_bytes(spec["sse"])
    if "eventstream" in spec:
        headers.setdefault("content-type", "application/vnd.amazon.eventstream")
        return spec.get("status", 200), headers, eventstream_bytes(spec["eventstream"])
    return spec.get("status", 200), headers, (spec.get("text") or "").encode()


def _httpx_handle(self, request: httpx.Request) -> httpx.Response:
    request.read()
    STATE["requests"].append({
        "method": request.method,
        "url": str(request.url),
        "headers": _headers(request.headers.items()),
        "body": _body(request.content),
    })
    status, headers, data = response_bytes(_next_response())
    return httpx.Response(status, headers=headers, content=data, request=request)


httpx.HTTPTransport.handle_request = _httpx_handle

import botocore.auth  # noqa: E402
import botocore.awsrequest  # noqa: E402
import botocore.httpsession  # noqa: E402
import datetime  # noqa: E402
import urllib3  # noqa: E402

botocore.auth.get_current_datetime = lambda remove_tzinfo=True: datetime.datetime(2026, 1, 2, 3, 4, 5)


def _boto_send(self, request):
    body = request.body
    if hasattr(body, "read"):
        body = body.read()
    if isinstance(body, str):
        body = body.encode()
    STATE["requests"].append({
        "method": request.method,
        "url": request.url,
        "headers": _headers((k, v.decode() if isinstance(v, bytes) else v) for k, v in request.headers.items()),
        "body": _body(body),
    })
    status, headers, data = response_bytes(_next_response())
    raw = urllib3.HTTPResponse(body=io.BytesIO(data), headers=headers, status=status, preload_content=False)
    return botocore.awsrequest.AWSResponse(request.url, status, headers, raw)


botocore.httpsession.URLLib3Session.send = _boto_send

import google.auth.transport.requests  # noqa: E402


class _FakeAuthResponse:
    def __init__(self, status, headers, data):
        self.status = status
        self.headers = headers
        self.data = data


def _google_auth_call(self, url, method="GET", body=None, headers=None, timeout=None, **kwargs):
    if isinstance(body, bytes):
        body = body.decode()
    STATE["requests"].append({"method": method, "url": url, "headers": _headers((headers or {}).items()), "body": body})
    status, rheaders, data = response_bytes(_next_response())
    return _FakeAuthResponse(status, rheaders, data)


google.auth.transport.requests.Request.__call__ = _google_auth_call
time.sleep = lambda _s: None  # SDK retry backoff

# ------------------------------------------------------------------ llmai

import llmai  # noqa: E402
from llmai import get_client  # noqa: E402
from llmai.shared import (  # noqa: E402
    AnthropicClientConfig, AssistantMessage, AssistantReasoningItem, AssistantToolCall,
    AzureOpenAIClientConfig, BedrockClientConfig, CerebrasClientConfig, ChatGPTClientConfig,
    DeepSeekClientConfig, FireworksClientConfig, GenerationDefaults, GoogleClientConfig,
    ImageContentPart, JSONObjectResponse, JSONSchemaResponse, LiteLLMClientConfig,
    LMStudioClientConfig, OpenAIClientConfig, OpenRouterClientConfig, ReasoningConfig,
    SystemMessage, TextContentPart, TextResponse, TogetherAIClientConfig, Tool,
    ToolResponseMessage, UserMessage, VertexAIClientConfig, WebSearchTool,
)
from llmai.shared.errors import BaseError  # noqa: E402

CONFIGS = {
    "openai": OpenAIClientConfig, "azure": AzureOpenAIClientConfig, "vertex": VertexAIClientConfig,
    "chatgpt": ChatGPTClientConfig, "deepseek": DeepSeekClientConfig, "openrouter": OpenRouterClientConfig,
    "cerebras": CerebrasClientConfig, "fireworks": FireworksClientConfig, "togetherai": TogetherAIClientConfig,
    "lmstudio": LMStudioClientConfig, "google": GoogleClientConfig, "anthropic": AnthropicClientConfig,
    "bedrock": BedrockClientConfig, "litellm": LiteLLMClientConfig,
}


def build_part(p):
    if isinstance(p, str):
        return p
    if p["type"] == "text":
        return TextContentPart(text=p["text"])
    if "data_b64" in p:
        return ImageContentPart(data=base64.b64decode(p["data_b64"]), mime_type=p.get("mime_type"))
    return ImageContentPart(url=p["url"], mime_type=p.get("mime_type"))


def build_message(m):
    role = m["role"]
    content = m.get("content")
    parts = [build_part(p) for p in content] if isinstance(content, list) else content
    if role == "assistant" and isinstance(content, str):
        parts = [TextContentPart(text=content)]
    if role == "system":
        return SystemMessage(content=content)
    if role == "user":
        return UserMessage(content=parts)
    if role == "tool":
        return ToolResponseMessage(id=m["id"], content=parts)
    return AssistantMessage(
        id=m.get("id"),
        content=parts,
        thinking=[
            AssistantReasoningItem(
                id=t.get("id"), summary=t.get("summary", []),
                encrypted_content=t.get("encrypted_content"), signature=t.get("signature"),
                redacted_content=t.get("redacted_content"), provider=t.get("provider"), raw=t.get("raw"),
            )
            for t in m["thinking"]
        ] if m.get("thinking") else None,
        tool_calls=[
            AssistantToolCall(
                id=t["id"], name=t["name"], arguments=t.get("arguments"),
                thought_signature=base64.b64decode(t["thought_signature_b64"]) if t.get("thought_signature_b64") else None,
            )
            for t in m.get("tool_calls", [])
        ],
    )


def build_tool(t):
    if t.get("type") == "web_search":
        return WebSearchTool()
    return Tool(name=t["name"], description=t["description"], strict=t.get("strict", False), schema=t.get("schema"))


def build_response_format(r):
    if r is None:
        return None
    if r["type"] == "json_schema":
        kw = {"json_schema": r["json_schema"]}
        if "name" in r:
            kw["name"] = r["name"]
        if "strict" in r:
            kw["strict"] = r["strict"]
        return JSONSchemaResponse(**kw)
    if r["type"] == "json_object":
        return JSONObjectResponse()
    return TextResponse()


def dump(value):
    """JSON-friendly dump of llmai results (bytes as base64)."""
    if hasattr(value, "model_dump"):
        return dump(value.model_dump())
    if isinstance(value, dict):
        return {k: dump(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [dump(v) for v in value]
    if isinstance(value, bytes):
        return {"$bytes": base64.b64encode(value).decode()}
    if hasattr(value, "value") and not isinstance(value, (str, int, float, bool)):
        return value.value
    return value


def dump_assistant(m: AssistantMessage) -> dict:
    return {
        "id": m.id,
        "content": dump(m.content),
        "thinking": [dump({k: v for k, v in t.model_dump().items() if k != "raw"}) for t in (m.thinking or [])] or None,
        "tool_calls": [dump(t) for t in m.tool_calls],
    }


def dump_result(r) -> dict:
    out = {
        "type": r.type,
        "content": dump(r.content),
        "thinking": [dump({k: v for k, v in t.model_dump().items() if k != "raw"}) for t in (r.thinking or [])] or None,
        "tool_calls": [dump(t) for t in r.tool_calls],
        "usage": dump(r.usage),
        "finish_reason": r.finish_reason,
        "reasoning_state": dump(r.reasoning_state),
        "messages_len": len(r.messages),
        "last_message": dump_assistant(r.messages[-1]) if r.messages and isinstance(r.messages[-1], AssistantMessage) else None,
    }
    return out


def dump_event(e) -> dict:
    if getattr(e, "type", None) == "completion":
        return dump_result(e)
    return dump(e)


def presenton_error(exc) -> dict | None:
    sys.path.insert(0, str(SRC / "servers/fastapi")) if SRC else None
    try:
        from utils.provider_errors import normalize_provider_error
    except Exception:
        return None
    n = normalize_provider_error(exc)
    return {"status": n.status_code, "detail": n.detail, "code": n.error_code, "retryable": n.retryable}


SRC = Path(os.environ["PRESENTON_SRC"]) if os.environ.get("PRESENTON_SRC") else None


def run_case(case: dict) -> dict:
    STATE["responses"] = [dict(r) for r in case.get("responses", [])]
    STATE["requests"] = []
    cfg_kwargs = dict(case.get("config") or {})
    gen = case.get("generation")
    if gen:
        g = dict(gen)
        if "reasoning" in g:
            g["reasoning"] = ReasoningConfig(**g["reasoning"])
        cfg_kwargs["generation"] = GenerationDefaults(**g)
    result: dict = {}
    try:
        config = CONFIGS[case["provider"]](**cfg_kwargs)
        client = get_client(config=config)
        if case.get("op") == "list_models":
            result["models"] = client.list_available_models()
        else:
            req = case["request"]
            kwargs = {
                "model": req["model"],
                "messages": [build_message(m) for m in req["messages"]],
                "stream": req.get("stream", False),
            }
            if "tools" in req:
                kwargs["tools"] = [build_tool(t) for t in req["tools"]]
            if "tool_choice" in req:
                kwargs["tool_choice"] = req["tool_choice"]
            if "response_format" in req:
                kwargs["response_format"] = build_response_format(req["response_format"])
            for key in ("max_tokens", "max_output_tokens", "temperature", "extra_body", "profile"):
                if key in req:
                    kwargs[key] = req[key]
            if "reasoning" in req:
                kwargs["reasoning"] = ReasoningConfig(**req["reasoning"])
            out = client.generate(**kwargs)
            if kwargs["stream"]:
                result["events"] = [dump_event(e) for e in out]
            else:
                result["result"] = dump_result(out)
    except BaseError as exc:
        result["error"] = {
            "class": type(exc).__name__, "status_code": exc.status_code,
            "message": exc.message, "provider": exc.provider, "presenton": presenton_error(exc),
        }
    except Exception as exc:  # pydantic/config errors
        result["error"] = {"class": type(exc).__name__, "message": str(exc).splitlines()[0]}
    result["requests"] = STATE["requests"]
    return result


# ------------------------------------------------------------------ cases

SCHEMA = {
    "type": "object",
    "title": "Outline",
    "properties": {
        "title": {"type": "string", "description": "Title", "minLength": 3, "maxLength": 80},
        "when": {"type": "string", "format": "date-time"},
        "site": {"type": "string", "format": "uri"},
        "kind": {"const": "deck"},
        "choice": {"oneOf": [{"type": "string"}, {"type": "integer"}]},
        "slides": {
            "type": "array", "minItems": 1, "maxItems": 5,
            "items": {"$ref": "#/$defs/Slide"},
        },
        "meta": {"allOf": [{"$ref": "#/$defs/Meta"}], "default": None},
    },
    "required": ["title", "slides"],
    "$defs": {
        "Slide": {
            "type": "object", "title": "Slide",
            "properties": {
                "heading": {"type": "string"},
                "level": {"anyOf": [{"type": "integer", "enum": [1]}, {"type": "integer", "enum": [2]}]},
                "note": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": None},
            },
            "required": ["heading"],
            "additionalProperties": True,
        },
        "Meta": {"type": "object", "properties": {"author": {"type": "string"}}},
    },
}
SMALL_SCHEMA = {"type": "object", "properties": {"answer": {"type": "string"}}, "required": ["answer"]}
TOOL = {"name": "lookup", "description": "Look something up", "schema": {
    "type": "object", "properties": {"query": {"type": "string"}, "limit": {"type": "integer", "minimum": 1}},
    "required": ["query"]}}
TOOL2 = {"name": "preview", "description": "Preview a slide", "strict": True, "schema": SCHEMA}
PNG = base64.b64encode(b"\x89PNG\r\n\x1a\nfake").decode()

M_PLAIN = [
    {"role": "system", "content": "You write decks."},
    {"role": "user", "content": "Make an outline about tea."},
]
M_IMAGES = [
    {"role": "system", "content": "Describe images."},
    {"role": "user", "content": [
        {"type": "text", "text": "What is in these?"},
        {"type": "image", "url": "https://example.com/a.png", "mime_type": "image/png"},
        {"type": "image", "data_b64": PNG, "mime_type": "image/png"},
    ]},
]
M_HISTORY = [
    {"role": "system", "content": "Use tools."},
    {"role": "user", "content": "Find tea facts."},
    {"role": "assistant", "content": "Let me check.", "tool_calls": [
        {"id": "call_1", "name": "lookup", "arguments": "{\"query\": \"tea\"}"}]},
    {"role": "tool", "id": "call_1", "content": [{"type": "text", "text": "Tea is a drink."}]},
    {"role": "user", "content": "Thanks, summarize."},
]


def oa_chat(content="Hello there", *, tool_calls=None, reasoning=None, finish="stop", usage=True):
    msg = {"role": "assistant", "content": content}
    if tool_calls:
        msg["tool_calls"] = tool_calls
    if reasoning:
        msg["reasoning_content"] = reasoning
    body = {"id": "chatcmpl-1", "object": "chat.completion", "created": 1, "model": "m",
            "choices": [{"index": 0, "message": msg, "finish_reason": finish}]}
    if usage:
        body["usage"] = {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18,
                         "completion_tokens_details": {"reasoning_tokens": 3}}
    return {"json": body}


def oa_chunk(delta, finish=None, usage=None):
    c = {"id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m",
         "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
    if usage is not None:
        c["choices"] = []
        c["usage"] = usage
    return {"data": c}


def oa_stream(parts, *, reasoning=(), tool_deltas=(), finish="stop"):
    events = [oa_chunk({"role": "assistant", "content": ""})]
    events += [oa_chunk({"reasoning_content": r}) for r in reasoning]
    events += [oa_chunk({"content": p}) for p in parts]
    events += [oa_chunk({"tool_calls": [t]}) for t in tool_deltas]
    events.append(oa_chunk({}, finish=finish))
    events.append(oa_chunk({}, usage={"prompt_tokens": 5, "completion_tokens": 9, "total_tokens": 14}))
    events.append({"data": "[DONE]"})
    return {"sse": events}


TOOL_DELTAS = [
    {"index": 0, "id": "call_a", "type": "function", "function": {"name": "lookup", "arguments": ""}},
    {"index": 0, "function": {"arguments": "{\"query\": "}},
    {"index": 0, "function": {"arguments": "\"tea\"}"}},
]
OA_TOOL_CALL = [{"id": "call_a", "type": "function", "function": {"name": "lookup", "arguments": "{\"query\": \"tea\"}"}}]


def responses_body(text="Hi", *, tool=False, reasoning=False, status="completed"):
    output = []
    if reasoning:
        output.append({"id": "rs_1", "type": "reasoning", "summary": [{"type": "summary_text", "text": "Thinking about it"}],
                       "encrypted_content": "ENC"})
    if text:
        output.append({"id": "msg_1", "type": "message", "role": "assistant", "status": "completed",
                       "content": [{"type": "output_text", "text": text, "annotations": []}]})
    if tool:
        output.append({"id": "fc_1", "type": "function_call", "call_id": "call_r", "name": "lookup",
                       "arguments": "{\"query\":\"tea\"}", "status": "completed"})
    body = {"id": "resp_1", "object": "response", "created_at": 1, "status": status, "model": "m",
            "output": output, "parallel_tool_calls": True, "tool_choice": "auto", "tools": [],
            "usage": {"input_tokens": 10, "output_tokens": 20, "total_tokens": 30,
                      "output_tokens_details": {"reasoning_tokens": 4},
                      "input_tokens_details": {"cached_tokens": 0}}}
    if status == "incomplete":
        body["incomplete_details"] = {"reason": "max_output_tokens"}
    return body


def responses_stream(text_parts=("Hel", "lo"), *, tool=False, reasoning=False):
    ev = [{"event": "response.created", "data": {"type": "response.created", "sequence_number": 0,
                                                    "response": {**responses_body(None), "status": "in_progress", "output": []}}}]
    seq = 1

    def add(t, **kw):
        nonlocal seq
        ev.append({"event": t, "data": {"type": t, "sequence_number": seq, **kw}})
        seq += 1
    if reasoning:
        add("response.reasoning_summary_text.delta", item_id="rs_1", output_index=0, summary_index=0, delta="Thinking ")
        add("response.reasoning_summary_text.delta", item_id="rs_1", output_index=0, summary_index=0, delta="about it")
        add("response.reasoning_summary_text.done", item_id="rs_1", output_index=0, summary_index=0, text="Thinking about it")
    for p in text_parts:
        add("response.output_text.delta", item_id="msg_1", output_index=1, content_index=0, delta=p, logprobs=[])
    if tool:
        item = {"id": "fc_1", "type": "function_call", "call_id": "call_r", "name": "lookup", "arguments": "", "status": "in_progress"}
        add("response.output_item.added", output_index=2, item=item)
        add("response.function_call_arguments.delta", item_id="fc_1", output_index=2, delta="{\"query\":")
        add("response.function_call_arguments.delta", item_id="fc_1", output_index=2, delta="\"tea\"}")
        add("response.output_item.done", output_index=2, item={**item, "arguments": "{\"query\":\"tea\"}", "status": "completed"})
    add("response.completed", response=responses_body("".join(text_parts), tool=tool, reasoning=reasoning))
    return {"sse": ev}


def anth_msg(blocks, stop="end_turn"):
    return {"json": {"id": "msg_1", "type": "message", "role": "assistant", "model": "m", "content": blocks,
                     "stop_reason": stop, "stop_sequence": None,
                     "usage": {"input_tokens": 12, "output_tokens": 6, "cache_creation_input_tokens": 2,
                               "cache_read_input_tokens": 3}}}


def anth_stream(blocks_events):
    ev = [{"event": "message_start", "data": {"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "m", "content": [], "stop_reason": None,
        "stop_sequence": None, "usage": {"input_tokens": 12, "output_tokens": 1}}}}]
    for i, (start, deltas) in enumerate(blocks_events):
        ev.append({"event": "content_block_start", "data": {"type": "content_block_start", "index": i, "content_block": start}})
        for d in deltas:
            ev.append({"event": "content_block_delta", "data": {"type": "content_block_delta", "index": i, "delta": d}})
        ev.append({"event": "content_block_stop", "data": {"type": "content_block_stop", "index": i}})
    ev.append({"event": "message_delta", "data": {"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": None},
                                                  "usage": {"output_tokens": 15}}})
    ev.append({"event": "message_stop", "data": {"type": "message_stop"}})
    return {"sse": ev}


def gem_resp(parts, usage=True):
    body = {"candidates": [{"content": {"role": "model", "parts": parts}, "finishReason": "STOP", "index": 0}],
            "modelVersion": "gemini"}
    if usage:
        body["usageMetadata"] = {"promptTokenCount": 8, "candidatesTokenCount": 5, "totalTokenCount": 20,
                                 "thoughtsTokenCount": 7}
    return body


def bedrock_resp(blocks):
    return {"json": {"output": {"message": {"role": "assistant", "content": blocks}}, "stopReason": "end_turn",
                     "usage": {"inputTokens": 9, "outputTokens": 4, "totalTokens": 13}, "metrics": {"latencyMs": 5}}}


def models_list(ids, extra=None):
    return {"json": {"object": "list", "data": [{"id": i, "object": "model", "created": 0, "owned_by": "x", **(extra or {})} for i in ids]}}


CASES: dict[str, dict] = {}


def case(name, provider, request=None, responses=(), **kw):
    CASES[name] = {"provider": provider, "request": request, "responses": list(responses), **kw}


def req(model, messages=M_PLAIN, **kw):
    return {"model": model, "messages": messages, **kw}


RF_SCHEMA = {"type": "json_schema", "name": "response", "strict": False, "json_schema": SCHEMA}
RF_STRICT = {"type": "json_schema", "name": "response", "strict": True, "json_schema": SCHEMA}
RF_SMALL = {"type": "json_schema", "name": "response", "strict": False, "json_schema": SMALL_SCHEMA}
OA = {"api_key": "sk-test", "base_url": "http://mock.local/v1"}

# OpenAI-compatible chat completions (openai, custom, ollama)
case("openai_plain", "openai", req("gpt-4.1"), [oa_chat()], config=OA)
case("openai_default_url", "openai", req("mock-model"), [oa_chat()], config={"api_key": "sk-test"})
case("openai_schema", "openai", req("mock-model", response_format=RF_SCHEMA), [oa_chat("{\"title\": \"Tea\", \"slides\": []}")], config=OA)
case("openai_strict", "openai", req("mock-model", response_format=RF_STRICT), [oa_chat("{\"title\": \"Tea\"}")], config=OA)
case("openai_json_object", "openai", req("mock-model", response_format={"type": "json_object"}), [oa_chat("{\"a\": 1}")], config=OA)
case("openai_text_format", "openai", req("mock-model", response_format={"type": "text"}), [oa_chat("plain")], config=OA)
case("openai_tools", "openai", req("mock-model", tools=[TOOL, TOOL2]), [oa_chat(None, tool_calls=OA_TOOL_CALL, finish="tool_calls")], config=OA)
case("openai_tool_required", "openai", req("mock-model", tools=[TOOL, TOOL2], tool_choice={"mode": "required", "tools": ["lookup"]}),
     [oa_chat(None, tool_calls=OA_TOOL_CALL)], config=OA)
case("openai_tool_required_multi", "openai", req("mock-model", tools=[TOOL, TOOL2, {"type": "web_search"}], tool_choice={"mode": "required"}),
     [oa_chat("ok")], config=OA)
case("openai_history", "openai", req("mock-model", M_HISTORY, tools=[TOOL]), [oa_chat("Summary")], config=OA)
case("openai_images", "openai", req("mock-model", M_IMAGES), [oa_chat("Two pictures")], config=OA)
case("openai_reasoning_model", "openai", req("o3", max_tokens=5000), [oa_chat("x", reasoning="hmm")], config=OA,
     generation={"reasoning": {"enabled": True, "effort": "xhigh"}})
case("openai_reasoning_disabled", "openai", req("gpt-5"), [oa_chat("x")], config=OA,
     generation={"reasoning": {"enabled": False}})
case("openai_profile_fast", "openai", req("gpt-5", temperature=0.3), [oa_chat("x")], config=OA, generation={"profile": "fast"})
case("openai_profile_deep", "openai", req("gpt-4.1"), [oa_chat("x")], config=OA, generation={"profile": "deep"})
case("openai_model_max", "openai", req("gpt-4o-mini"), [oa_chat("x")], config=OA, generation={"profile": "model_max", "max_output_tokens": 999})
case("openai_extra_body", "openai", req("mock-model", extra_body={"enable_thinking": False, "provider": {"order": ["a"]}}), [oa_chat()], config=OA)
case("openai_stream", "openai", req("mock-model", stream=True), [oa_stream(["Hel", "lo"])], config=OA)
case("openai_stream_schema", "openai", req("mock-model", stream=True, response_format=RF_SMALL),
     [oa_stream(["{\"answer\":", " \"yes\"}"])], config=OA)
case("openai_stream_tools", "openai", req("mock-model", stream=True, tools=[TOOL]),
     [oa_stream(["Checking"], tool_deltas=TOOL_DELTAS, finish="tool_calls")], config=OA)
case("openai_stream_reasoning", "openai", req("mock-model", stream=True), [oa_stream(["Done"], reasoning=["Let ", "me think"])], config=OA)
case("openai_negotiate_max_tokens", "openai", req("mock-model"), [
    {"status": 400, "json": {"error": {"message": "Unsupported parameter: 'max_completion_tokens' is not supported with this model. Use 'max_tokens' instead.",
                                       "type": "invalid_request_error", "param": "max_completion_tokens", "code": "unsupported_parameter"}}},
    oa_chat("ok")], config=OA)
case("openai_error_401", "openai", req("mock-model"), [
    {"status": 401, "json": {"error": {"message": "Incorrect API key provided: sk-test.", "type": "invalid_request_error", "code": "invalid_api_key"}}}], config=OA)
case("openai_error_500_retries", "openai", req("mock-model"), [
    {"status": 500, "json": {"error": {"message": "boom"}}}, {"status": 503, "text": "busy"}, oa_chat("finally")], config=OA)
case("openai_error_429", "openai", req("mock-model"), [
    {"status": 429, "headers": {"x-should-retry": "false"}, "json": {"error": {"message": "Rate limit reached", "code": "rate_limit_exceeded"}}}], config=OA)
case("openai_error_context", "openai", req("mock-model"), [
    {"status": 400, "json": {"error": {"message": "This model's maximum context length is 8192 tokens.", "code": "context_length_exceeded"}}}], config=OA)
case("openai_error_404_model", "openai", req("mock-model"), [
    {"status": 404, "json": {"error": {"message": "The model `x` does not exist", "code": "model_not_found"}}}], config=OA)
case("openai_empty_choices", "openai", req("mock-model"), [{"json": {"id": "x", "object": "chat.completion", "created": 1, "model": "m", "choices": []}}], config=OA)
case("openai_list_models", "openai", op="list_models", responses=[models_list(["b-model", "a-model", "b-model"])], config=OA)
case("openai_list_models_ollama_shape", "openai", op="list_models", responses=[{"json": {"models": [{"name": "llama3.2:3b"}, {"model": "x"}]}}], config=OA)
case("openai_list_models_bad", "openai", op="list_models", responses=[{"json": {"nope": 1}}], config=OA)
case("ollama_plain", "openai", req("llama3.2:3b"), [oa_chat()], config={"api_key": "ollama", "base_url": "http://ollama.local:11434/v1"})

# OpenAI Responses API (use_openai_responses_api, Azure)
OAR = {**OA, "api_type": "responses"}
case("responses_plain", "openai", req("gpt-4.1"), [{"json": responses_body("Hi there")}], config=OAR)
case("responses_schema", "openai", req("mock-model", response_format=RF_STRICT), [{"json": responses_body("{\"title\": \"T\"}")}], config=OAR)
case("responses_tools_web", "openai", req("mock-model", tools=[TOOL, {"type": "web_search"}]), [{"json": responses_body("", tool=True)}], config=OAR)
case("responses_tools_required", "openai", req("mock-model", tools=[TOOL], tool_choice={"mode": "required"}), [{"json": responses_body("", tool=True)}], config=OAR)
case("responses_history", "openai", req("mock-model", M_HISTORY + [
    {"role": "assistant", "id": "msg_9", "content": "Earlier", "thinking": [{"id": "rs_9", "summary": ["s"], "encrypted_content": "E"}]},
    {"role": "user", "content": "go"}]), [{"json": responses_body("ok")}], config=OAR)
case("responses_images", "openai", req("mock-model", M_IMAGES), [{"json": responses_body("ok")}], config=OAR)
case("responses_reasoning", "openai", req("o3"), [{"json": responses_body("ok", reasoning=True)}], config=OAR,
     generation={"reasoning": {"enabled": True, "effort": "medium", "trace": "full"}})
case("responses_reasoning_none_trace", "openai", req("gpt-5"), [{"json": responses_body("ok", status="incomplete")}], config=OAR,
     generation={"reasoning": {"effort": "low", "trace": "none"}})
case("responses_instructions", "openai", req("mock-model"), [{"json": responses_body("ok")}],
     config={**OAR, "provide_system_message_as_instructions": True})
case("responses_stream", "openai", req("mock-model", stream=True), [responses_stream()], config=OAR)
case("responses_stream_tools", "openai", req("o3", stream=True, tools=[TOOL]), [responses_stream(("A",), tool=True, reasoning=True)], config=OAR)
AZ = {"api_key": "az-key", "api_version": "2025-04-01-preview", "endpoint": "https://res.openai.azure.com", "deployment": "dep"}
case("azure_plain", "azure", req("gpt-4.1"), [{"json": responses_body("Hi")}], config=AZ)
case("azure_base_url_stream", "azure", req("gpt-4.1", stream=True, response_format=RF_SMALL), [responses_stream(("{\"answer\":\"y\"}",))],
     config={"api_key": "az-key", "api_version": "v1", "base_url": "https://res.openai.azure.com/openai/v1"})

# DeepSeek
DS = {"api_key": "ds-key"}
case("deepseek_plain", "deepseek", req("deepseek-chat"), [oa_chat("hi")], config=DS)
case("deepseek_schema", "deepseek", req("deepseek-chat", response_format=RF_SMALL),
     [oa_chat(None, tool_calls=[{"id": "c1", "type": "function", "function": {"name": "response", "arguments": "{\"answer\": \"x\"}"}}])], config=DS)
case("deepseek_schema_tools", "deepseek", req("deepseek-chat", response_format=RF_SMALL, tools=[TOOL], tool_choice={"mode": "auto", "tools": ["lookup"]}),
     [oa_chat("x")], config={**DS, "base_url": "https://api.deepseek.com/beta"})
case("deepseek_thinking_off", "deepseek", req("deepseek-reasoner", extra_body={"thinking": {"type": "disabled"}}), [oa_chat("x", reasoning="r")],
     config=DS, generation={"reasoning": {"enabled": False}})
case("deepseek_reasoning_on", "deepseek", req("deepseek-reasoner", M_HISTORY), [oa_chat("x", reasoning="r")],
     config=DS, generation={"reasoning": {"enabled": True}})
case("deepseek_stream_schema", "deepseek", req("deepseek-chat", stream=True, response_format=RF_SMALL),
     [oa_stream([], tool_deltas=[
         {"index": 0, "id": "c1", "type": "function", "function": {"name": "response", "arguments": ""}},
         {"index": 0, "function": {"arguments": "{\"answer\""}},
         {"index": 0, "function": {"arguments": ": \"y\"}"}}], reasoning=["think"])], config=DS)
case("deepseek_stream_tools", "deepseek", req("deepseek-chat", stream=True, tools=[TOOL]),
     [oa_stream(["a"], tool_deltas=TOOL_DELTAS)], config=DS)

# OpenRouter / Cerebras (live capability discovery), Fireworks, Together, LM Studio, LiteLLM
case("openrouter_plain", "openrouter", req("openai/gpt-4o", extra_body={"provider": {"order": ["azure"], "allow_fallbacks": False}}),
     [models_list(["openai/gpt-4o"], {"supported_parameters": ["tools", "max_tokens"], "top_provider": {"max_completion_tokens": 16384}}), oa_chat("hi")],
     config={"api_key": "or-key"})
case("openrouter_reasoning_details", "openrouter", req("mock/unknown", M_HISTORY + [
    {"role": "assistant", "content": "x", "thinking": [{"summary": ["t"], "raw": {"type": "reasoning.text", "text": "t"}}]},
    {"role": "user", "content": "go"}]),
     [models_list(["other"]), {"json": {"id": "x", "object": "chat.completion", "created": 1, "model": "m", "choices": [{"index": 0, "finish_reason": "stop",
        "message": {"role": "assistant", "content": "ok", "reasoning_details": [{"type": "reasoning.text", "text": "deep", "id": "r1"}]}}]}}],
     config={"api_key": "or-key", "base_url": "http://openrouter.local/api/v1"})
case("openrouter_strict", "openrouter", req("mock/unknown", response_format=RF_STRICT, tools=[TOOL2]), [models_list([]), oa_chat("{}")], config={"api_key": "or-key"})
case("cerebras_tools", "cerebras", req("gpt-oss-120b", tools=[TOOL, TOOL2], response_format=RF_STRICT),
     [models_list(["gpt-oss-120b"], {"max_completion_tokens": 32768}), oa_chat("{}")], config={"api_key": "cb-key"})
case("fireworks_schema", "fireworks", req("accounts/fireworks/models/llama-v3p1-8b-instruct", M_HISTORY, response_format=RF_SCHEMA, tools=[TOOL2]),
     [oa_chat("{\"title\": \"x\"}", reasoning="r")], config={"api_key": "fw-key"})
case("fireworks_stream", "fireworks", req("x", stream=True), [oa_stream(["a"], reasoning=["r"])], config={"api_key": "fw-key", "base_url": "http://fw.local/v1"})
case("together_plain", "togetherai", req("openai/gpt-oss-20b", M_HISTORY + [{"role": "assistant", "content": "x", "thinking": [{"summary": ["a", "b"]}]}, {"role": "user", "content": "y"}],
     response_format=RF_STRICT), [{"json": {"id": "x", "object": "chat.completion", "created": 1, "model": "m", "choices": [
         {"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "{}", "reasoning": "because"}}]}}], config={"api_key": "tg-key"})
case("together_list_models", "togetherai", op="list_models", responses=[{"json": [{"id": "m1"}, {"id": "m2"}]}], config={"api_key": "tg-key"})
case("lmstudio_plain", "lmstudio", req("openai/gpt-oss-20b", response_format=RF_SCHEMA, tools=[TOOL2]), [oa_chat("{}")], config={"base_url": "http://localhost:1234"})
case("litellm_plain", "litellm", req("gpt-4.1", response_format=RF_STRICT, tools=[TOOL2], extra_body={"x": 1}), [oa_chat("{}")],
     config={"base_url": "http://litellm.local/v1", "extra_kwargs": {"metadata": {"a": 1}}})
case("litellm_no_key", "litellm", req("gpt-4.1"), [oa_chat("x")], config={"base_url": "http://litellm.local/v1"})

# Anthropic
AN = {"api_key": "an-key"}
TOOL_USE = {"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {"query": "tea", "n": 1.5, "u": "é"}}
case("anthropic_plain", "anthropic", req("claude-sonnet-4-5"), [anth_msg([{"type": "text", "text": "Hi"}])], config=AN)
case("anthropic_custom_base", "anthropic", req("mock-model", max_tokens=100, temperature=0.0), [anth_msg([{"type": "text", "text": "Hi"}])],
     config={**AN, "base_url": "http://anthropic.local"})
case("anthropic_schema", "anthropic", req("mock-model", response_format=RF_SCHEMA),
     [anth_msg([{"type": "tool_use", "id": "t1", "name": "response", "input": {"title": "x", "slides": []}}], "tool_use")], config=AN)
case("anthropic_strict_retry", "anthropic", req("mock-model", response_format=RF_STRICT, tools=[TOOL]), [
    {"status": 400, "json": {"type": "error", "error": {"type": "invalid_request_error", "message": "The compiled grammar is too large"}}},
    anth_msg([{"type": "tool_use", "id": "t1", "name": "response", "input": {"title": "x"}}])], config=AN)
case("anthropic_tools", "anthropic", req("mock-model", M_HISTORY, max_tokens=1000, tools=[TOOL, {"type": "web_search"}], tool_choice={"mode": "required", "tools": ["lookup"]}),
     [anth_msg([{"type": "text", "text": "a"}, TOOL_USE])], config=AN)
case("anthropic_tools_any", "anthropic", req("mock-model", tools=[TOOL, TOOL2], tool_choice={"mode": "required"}, response_format=RF_SMALL),
     [anth_msg([TOOL_USE])], config=AN)
case("anthropic_images", "anthropic", req("mock-model", M_IMAGES), [anth_msg([{"type": "text", "text": "x"}])], config=AN)
case("anthropic_thinking", "anthropic", req("claude-sonnet-4-5", max_tokens=16000, messages=M_HISTORY + [
    {"role": "assistant", "content": "x", "thinking": [{"summary": ["thought"], "signature": "sig"}, {"redacted_content": "RED"}]},
    {"role": "user", "content": "y"}]),
     [anth_msg([{"type": "thinking", "thinking": "hmm", "signature": "s1"}, {"type": "redacted_thinking", "data": "zz"}, {"type": "text", "text": "ok"}])],
     config=AN, generation={"reasoning": {"enabled": True, "effort": "high"}})
case("anthropic_effort_levels", "anthropic", req("claude-opus-4-6", stream=True), [anth_stream([({"type": "text", "text": ""}, [{"type": "text_delta", "text": "ok"}])])],
     config=AN, generation={"reasoning": {"enabled": True, "effort": "xhigh"}})
case("anthropic_disabled", "anthropic", req("claude-sonnet-4-5", max_tokens=2000), [anth_msg([{"type": "text", "text": "ok"}])],
     config=AN, generation={"reasoning": {"enabled": False}})
case("anthropic_budget_profile_deep", "anthropic", req("claude-sonnet-4-5", stream=True), [anth_stream([({"type": "text", "text": ""}, [{"type": "text_delta", "text": "ok"}])])],
     config=AN, generation={"profile": "deep"})
case("anthropic_stream", "anthropic", req("mock-model", stream=True), [anth_stream([
    ({"type": "text", "text": ""}, [{"type": "text_delta", "text": "Hel"}, {"type": "text_delta", "text": "lo"}])])], config=AN)
case("anthropic_stream_full", "anthropic", req("claude-sonnet-4-5", stream=True, tools=[TOOL], response_format=RF_SMALL), [anth_stream([
    ({"type": "thinking", "thinking": "", "signature": ""}, [{"type": "thinking_delta", "thinking": "Let me"}, {"type": "thinking_delta", "thinking": " see"},
                                                            {"type": "signature_delta", "signature": "SIG"}]),
    ({"type": "text", "text": ""}, [{"type": "text_delta", "text": "Calling"}]),
    ({"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {}}, [{"type": "input_json_delta", "partial_json": "{\"query\""},
                                                                           {"type": "input_json_delta", "partial_json": ": \"tea\"}"}]),
    ({"type": "tool_use", "id": "toolu_2", "name": "response", "input": {}}, [{"type": "input_json_delta", "partial_json": "{\"answer\": \"ok\"}"}]),
])], config=AN, generation={"reasoning": {"enabled": True, "budget_tokens": 2048}})
case("anthropic_error_overloaded", "anthropic", req("mock-model"), [
    {"status": 529, "json": {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}},
    {"status": 529, "json": {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}},
    {"status": 529, "json": {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}}], config=AN)
case("anthropic_error_credit", "anthropic", req("mock-model"), [
    {"status": 400, "json": {"type": "error", "error": {"type": "invalid_request_error", "message": "Your credit balance is too low to access the Anthropic API."}}}], config=AN)
case("anthropic_list_models", "anthropic", op="list_models", responses=[{"json": {"data": [{"id": "claude-x", "type": "model"}, {"id": "claude-y", "type": "model"}],
                                                                               "has_more": False, "first_id": "claude-x", "last_id": "claude-y"}}], config=AN)

# Google Gemini + Vertex
GG = {"api_key": "g-key"}
case("google_plain", "google", req("models/gemini-2.5-flash"), [{"json": gem_resp([{"text": "Hi"}])}], config=GG)
case("google_schema", "google", req("mock-model", response_format=RF_SCHEMA, temperature=0.5), [{"json": gem_resp([{"text": "{\"title\": \"x\"}"}])}], config=GG)
case("google_tools", "google", req("mock-model", M_HISTORY, tools=[TOOL, TOOL2, {"type": "web_search"}], tool_choice={"mode": "required", "tools": ["lookup"]}),
     [{"json": gem_resp([{"functionCall": {"name": "lookup", "args": {"query": "tea"}}, "thoughtSignature": base64.b64encode(b"sig").decode()}])}], config=GG)
case("google_images", "google", req("mock-model", M_IMAGES + [{"role": "user", "content": [
    {"type": "image", "url": "data:image/png;base64," + PNG}, {"type": "image", "url": "gs://bucket/x.jpg", "mime_type": "image/jpeg"}]}]),
     [{"json": gem_resp([{"text": "x"}])}], config=GG)
case("google_thinking", "google", req("gemini-2.5-flash"), [{"json": gem_resp([{"text": "plan", "thought": True}, {"text": "answer"}])}], config=GG,
     generation={"reasoning": {"enabled": True, "effort": "high"}})
case("google_thinking_off", "google", req("gemini-2.5-flash"), [{"json": gem_resp([{"text": "a"}])}], config=GG,
     generation={"reasoning": {"enabled": False}})
case("google_stream", "google", req("mock-model", stream=True, tools=[TOOL]), [{"sse": [
    {"data": gem_resp([{"text": "think", "thought": True}], usage=False)},
    {"data": gem_resp([{"text": "Hel"}], usage=False)},
    {"data": gem_resp([{"text": "lo"}, {"functionCall": {"id": "fc1", "name": "lookup", "args": {"query": "q"}}}])}]}], config=GG)
case("google_empty", "google", req("mock-model"), [{"json": {"candidates": []}}], config=GG)
case("google_error_403", "google", req("mock-model"), [
    {"status": 403, "json": {"error": {"code": 403, "message": "API key not valid. Please pass a valid API key.", "status": "PERMISSION_DENIED"}}}], config=GG)
case("google_error_429", "google", req("mock-model"), [
    {"status": 429, "json": {"error": {"code": 429, "message": "Quota exceeded", "status": "RESOURCE_EXHAUSTED"}}}], config=GG)
case("google_list_models", "google", op="list_models", responses=[{"json": {"models": [{"name": "models/gemini-a"}, {"name": "models/gemini-b"}]}}], config=GG)
case("vertex_api_key", "vertex", req("gemini-2.5-flash"), [{"json": gem_resp([{"text": "Hi"}])}], config={"api_key": "v-key"})
case("vertex_stream_api_key", "vertex", req("gemini-2.5-flash", stream=True), [{"sse": [{"data": gem_resp([{"text": "Hi"}])}]}], config={"api_key": "v-key"})

# Bedrock
BR_KEY = {"region": "us-east-1", "api_key": "br-key"}
BR_AWS = {"region": "eu-west-1", "aws_access_key_id": "AKIDEXAMPLE", "aws_secret_access_key": "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"}
BRM = "us.anthropic.claude-haiku-4-5-20251001-v1:0"
case("bedrock_plain", "bedrock", req(BRM), [bedrock_resp([{"text": "Hi"}])], config=BR_KEY)
case("bedrock_sigv4", "bedrock", req("mock-model", M_IMAGES[:1] + [{"role": "user", "content": [
    {"type": "text", "text": "x"}, {"type": "image", "data_b64": PNG, "mime_type": "image/png"}]}], temperature=0.1),
     [bedrock_resp([{"text": "Hi"}])], config=BR_AWS)
case("bedrock_sigv4_session", "bedrock", req("mock-model"), [bedrock_resp([{"text": "Hi"}])],
     config={**BR_AWS, "aws_session_token": "TOKEN/with+chars="})
case("bedrock_schema_tools", "bedrock", req(BRM, M_HISTORY, response_format=RF_SCHEMA, tools=[TOOL, TOOL2]),
     [bedrock_resp([{"reasoningContent": {"reasoningText": {"text": "hm", "signature": "sg"}}}, {"text": "{\"title\": \"x\"}"},
                    {"toolUse": {"toolUseId": "tu1", "name": "lookup", "input": {"query": "q"}}}])], config=BR_KEY,
     generation={"reasoning": {"enabled": True}})
case("bedrock_schema_fallback", "bedrock", req("mock-model", response_format=RF_SMALL), [
    {"status": 400, "headers": {"x-amzn-errortype": "ValidationException"}, "json": {"message": "Extra inputs are not permitted: outputConfig"}},
    bedrock_resp([{"toolUse": {"toolUseId": "tu1", "name": "response", "input": {"answer": "a"}}}])], config=BR_KEY)
case("bedrock_stream", "bedrock", req("mock-model", stream=True, tools=[TOOL]), [{"eventstream": [
    {"event_type": "messageStart", "payload": {"role": "assistant"}},
    {"event_type": "contentBlockDelta", "payload": {"contentBlockIndex": 0, "delta": {"reasoningContent": {"text": "think"}}}},
    {"event_type": "contentBlockStop", "payload": {"contentBlockIndex": 0}},
    {"event_type": "contentBlockDelta", "payload": {"contentBlockIndex": 1, "delta": {"text": "Hel"}}},
    {"event_type": "contentBlockDelta", "payload": {"contentBlockIndex": 1, "delta": {"text": "lo"}}},
    {"event_type": "contentBlockStop", "payload": {"contentBlockIndex": 1}},
    {"event_type": "contentBlockStart", "payload": {"contentBlockIndex": 2, "start": {"toolUse": {"toolUseId": "tu1", "name": "lookup"}}}},
    {"event_type": "contentBlockDelta", "payload": {"contentBlockIndex": 2, "delta": {"toolUse": {"input": "{\"query\":"}}}},
    {"event_type": "contentBlockDelta", "payload": {"contentBlockIndex": 2, "delta": {"toolUse": {"input": "\"q\"}"}}}},
    {"event_type": "contentBlockStop", "payload": {"contentBlockIndex": 2}},
    {"event_type": "messageStop", "payload": {"stopReason": "tool_use"}},
    {"event_type": "metadata", "payload": {"usage": {"inputTokens": 3, "outputTokens": 4, "totalTokens": 7}, "metrics": {"latencyMs": 1}}}]}],
     config=BR_KEY)
case("bedrock_stream_error", "bedrock", req("mock-model", stream=True), [{"eventstream": [
    {"event_type": "messageStart", "payload": {"role": "assistant"}},
    {"event_type": "throttlingException", "message_type": "exception", "payload": {"message": "Too many requests"}}]}], config=BR_KEY)
case("bedrock_error_auth", "bedrock", req("mock-model"), [
    {"status": 403, "headers": {"x-amzn-errortype": "AccessDeniedException:http://internal.amazon.com/coral/com.amazon.coral.service/"},
     "json": {"message": "You don't have access to the model"}}], config=BR_KEY)

# ChatGPT (Codex) Responses transport
CG = {"access_token": "cg-token", "account_id": "acct-1", "session_id": "sess-1"}
case("chatgpt_plain", "chatgpt", req("gpt-5.5"), [responses_stream(("Hi",))], config=CG)
case("chatgpt_schema_tools", "chatgpt", req("gpt-5.5", M_HISTORY + [
    {"role": "assistant", "content": "x", "thinking": [{"id": "rs_1", "summary": ["s"], "encrypted_content": "E"}, {"id": "rs_2", "summary": ["t"]}]},
    {"role": "user", "content": "y"}], response_format=RF_SMALL, tools=[TOOL, {"type": "web_search"}]),
     [responses_stream(("{\"answer\":\"a\"}",), tool=True, reasoning=True)], config=CG,
     generation={"reasoning": {"effort": "high"}})
case("chatgpt_stream", "chatgpt", req("gpt-5.5", stream=True, tools=[TOOL], tool_choice={"mode": "required"}),
     [responses_stream(("A",), tool=True)], config={"access_token": "cg-token", "session_id": "sess-1"})
case("chatgpt_list_models", "chatgpt", op="list_models", responses=[
    {"status": 400, "json": {"detail": "bad version"}},
    {"json": {"models": [{"slug": "b", "priority": 2}, {"slug": "a", "priority": 1}, {"slug": "h", "visibility": "hide"}, {"slug": "z"}]}}], config=CG)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    only = set(os.environ.get("ONLY", "").split(",")) - {""}
    for name, spec in CASES.items():
        if only and name not in only:
            continue
        outcome = run_case(spec)
        fixture = {"name": name, **spec, "expected": outcome}
        (OUT / f"{name}.json").write_text(json.dumps(fixture, indent=1, ensure_ascii=False) + "\n")
        status = "error " + outcome["error"]["class"] if "error" in outcome else "ok"
        print(f"{name}: {len(outcome['requests'])} request(s), {status}")


if __name__ == "__main__":
    main()
