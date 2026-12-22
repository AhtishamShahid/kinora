"""Capture the upstream MCP server's wire behaviour as fixtures.

Runs the real `mcp_server.create_mcp_server` (fastmcp, Streamable HTTP) on
uvicorn with a stub token verifier and a mock REST API, sends a list of MCP
HTTP exchanges and records status, headers and body of each, plus the REST
requests the tools made. Also dumps initialize/tools/list per generation mode.

Run from servers/fastapi of the upstream checkout with the upstream venv:
  APP_DATA_DIRECTORY=... TEMP_DIRECTORY=... USER_CONFIG_PATH=... \
    python /path/to/tools/mcp/capture.py <out_dir>
"""
import asyncio
import json
import os
import socket
import sys
import threading
import time

sys.path.insert(0, os.getcwd())

import httpx  # noqa: E402
import httpx2  # noqa: E402
import uvicorn  # noqa: E402
from fastmcp.server.auth import AccessToken, TokenVerifier  # noqa: E402

import mcp_server as m  # noqa: E402

VALID = "sk-presenton-valid0000000000000000"
OTHER = "sk-presenton-other0000000000000000"
API_CALLS: list[dict] = []


class StubVerifier(TokenVerifier):
    async def verify_token(self, token):
        users = {VALID: "user-1", OTHER: "user-2"}
        if token not in users:
            return None
        uid = users[token]
        return AccessToken(token=token, client_id=uid, scopes=[], claims={
            "u": uid, "role": "user", "user_id": uid, "api_key_id": "k",
            "internal_session_token": "jwt-" + uid,
        })


def api_handler(request: httpx2.Request) -> httpx2.Response:
    body = request.content.decode() if request.content else None
    API_CALLS.append({
        "method": request.method,
        "url": str(request.url),
        "headers": {k: v for k, v in request.headers.items()},
        "body": body,
    })
    path = request.url.path
    js = lambda status, obj: httpx2.Response(status, json=obj)  # noqa: E731
    if path == "/api/v1/ppt/template/all":
        return httpx2.Response(200, content=b'{"items":[],"total":0,"page":1,"page_size":20}',
                               headers={"content-type": "application/json"})
    if path == "/api/v1/ppt/files/mcp-upload":
        payload = json.loads(body or "{}")
        files = payload.get("files")
        if files == []:
            return js(422, {"detail": [{"loc": ["body", "files"], "msg": "short", "type": "too_short"}],
                            "code": "validation_error", "retryable": False, "status_code": 422})
        if files and files[0].get("filename") == "text.txt":
            return httpx2.Response(200, content=b"plain text body", headers={"content-type": "text/plain"})
        if files and files[0].get("filename") == "list.txt":
            return js(200, ["a", 1, None, True, 1.5])
        if files and files[0].get("filename") == "boom.txt":
            return httpx2.Response(500, content=b"Internal Server Error", headers={"content-type": "text/plain"})
        if files and files[0].get("filename") == "empty.txt":
            return httpx2.Response(500, content=b"")
        if files and files[0].get("filename") == "unicode.txt":
            return js(200, {"s": "caf\u00e9 \u2603 \"q\" \\ /", "f": 1.0, "g": 1e20, "n": -0.5, "nested": {"z": None}})
        return js(200, {"file_paths": ["/tmp/x/notes.txt"]})
    if path.startswith("/api/v1/async-tasks/status/"):
        tid = path.rsplit("/", 1)[1]
        if tid == "missing":
            return js(404, {"detail": "No async task found", "code": "not_found", "status_code": 404,
                            "retryable": False, "source": "server"})
        if tid == "rich":
            return js(200, {"id": tid, "status": "pending", "error": None, "data": {"path": "/x", "n": None, "u": "caf\u00e9", "f": 1e-5}})
        return js(200, {"id": tid, "status": "pending", "data": {"path": "/x"}})
    return js(200, {"ok": True, "path": path})


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def start(mode):
    os.environ["PRESENTATION_GENERATION_MODE"] = mode
    client = httpx2.AsyncClient(base_url=m.MCP_API_BASE_URL, transport=httpx2.MockTransport(api_handler),
                                event_hooks={"request": [m.attach_request_auth_header]})
    mcp = m.create_mcp_server(client, name="Presenton API (OpenAPI)", auth=StubVerifier())
    app = mcp.http_app(transport="http", host_origin_protection=True, allowed_hosts=m.MCP_ALLOWED_HOSTS,
                       allowed_origins=m.get_mcp_allowed_origins())
    port = free_port()
    server = uvicorn.Server(uvicorn.Config(app, host="127.0.0.1", port=port, log_level="error"))
    t = threading.Thread(target=server.run, daemon=True)
    t.start()
    for _ in range(200):
        if server.started:
            break
        time.sleep(0.05)
    return server, port


ACCEPT = "application/json, text/event-stream"


def H(token=VALID, sid=None, **extra):
    h = {"Host": "localhost:8001", "Accept": ACCEPT, "Content-Type": "application/json",
         "X-Forwarded-Host": "127.0.0.1:5001", "X-Forwarded-Proto": "http"}
    if token:
        h["Authorization"] = f"Bearer {token}"
    if sid:
        h["Mcp-Session-Id"] = sid
        h["Mcp-Protocol-Version"] = "2025-06-18"
    for k, v in extra.items():
        if k == "sid_hdr":
            continue
        k = k.replace("_", "-")
        if v is None:
            h.pop(k, None)
        else:
            h[k] = v
    return h


def init_body(pv="2025-06-18", rid=1):
    return {"jsonrpc": "2.0", "id": rid, "method": "initialize",
            "params": {"protocolVersion": pv, "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}


KEEP_HEADERS = {"content-type", "mcp-session-id", "www-authenticate", "allow", "cache-control", "connection",
                "content-length", "x-accel-buffering", "location"}


def run_cases(port):
    base = f"http://127.0.0.1:{port}"
    cases = []
    c = httpx.Client(timeout=30)

    def req(name, method, headers, body=None, raw=None, path="/mcp", sid_var=False):
        API_CALLS.clear()
        content = raw if raw is not None else (json.dumps(body) if body is not None else None)
        r = c.request(method, base + path, headers=headers, content=content)
        time.sleep(0.05)
        cases.append({
            "name": name, "method": method, "path": path,
            "headers": headers, "body": content,
            "status": r.status_code,
            "resp_headers": {k: v for k, v in r.headers.items() if k in KEEP_HEADERS},
            "resp_body": r.text,
            "api_calls": list(API_CALLS),
        })
        return r

    req("init_no_auth", "POST", H(token=None), init_body())
    req("no_auth_bad_origin", "POST", H(token=None, Origin="http://evil.example"), init_body())
    req("no_auth_bad_ctype", "POST", H(token=None, Content_Type="text/plain"), init_body())
    req("bad_origin_ok_public", "POST", H(Origin="https://127.0.0.1"), init_body())
    req("origin_ipv6", "POST", H(Origin="http://[::1]:9"), init_body())
    req("origin_null", "POST", H(Origin="null"), init_body())
    req("ctype_charset", "POST", H(Content_Type="application/json; charset=utf-8"), init_body())
    req("ctype_upper", "POST", H(Content_Type="Application/JSON"), init_body())
    req("accept_wild", "POST", H(Accept="*/*"), init_body())
    req("accept_partial_wild", "POST", H(Accept="application/*, text/*"), init_body())
    req("no_accept", "POST", H(Accept=None), init_body())
    req("head", "HEAD", H())
    req("options", "OPTIONS", H())
    req("init_no_params", "POST", H(), {"jsonrpc": "2.0", "id": 1, "method": "initialize"})
    req("init_empty_params", "POST", H(), {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
    req("init_pv_int", "POST", H(), {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 5, "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}})
    req("init_extra", "POST", H(), {"jsonrpc": "2.0", "id": "s", "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {"roots": {}}, "clientInfo": {"name": "t", "version": "0", "title": "T"}, "x": 1}, "extra": 2})
    req("init_with_unknown_sid", "POST", H(sid="nope"), init_body())
    req("notification_no_session", "POST", H(), {"jsonrpc": "2.0", "method": "notifications/initialized"})
    req("v_jsonrpc_1", "POST", H(), {"jsonrpc": "1.0", "id": 1, "method": "ping"})
    req("v_id_float", "POST", H(), {"jsonrpc": "2.0", "id": 1.5, "method": "ping"})
    req("v_id_null", "POST", H(), {"jsonrpc": "2.0", "id": None, "method": "ping"})
    req("v_method_int", "POST", H(), {"jsonrpc": "2.0", "id": 1, "method": 5})
    req("v_array_empty", "POST", H(), raw="[]")
    req("v_number", "POST", H(), raw="1")
    req("v_null", "POST", H(), raw="null")
    req("v_string", "POST", H(), raw='"x"')
    req("v_empty_body", "POST", H(), raw="")
    req("v_trailing", "POST", H(), raw='{"a":1} x')
    req("v_eof", "POST", H(), raw='{"a":')
    req("v_params_list", "POST", H(), {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": [1]})
    req("v_long_input", "POST", H(), {"jsonrpc": "2.0", "idx": "a" * 200})
    req("modern_tools_list", "POST", H(Mcp_Protocol_Version="2026-07-28"), {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}}}})
    req("modern_tools_list_nometa", "POST", H(Mcp_Protocol_Version="2026-07-28"), {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    req("modern_bad_version", "POST", H(Mcp_Protocol_Version="1999-01-01"), {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    req("modern_initialize", "POST", H(Mcp_Protocol_Version="2026-07-28"), init_body())
    MV = "2026-07-28"
    META = {"io.modelcontextprotocol/protocolVersion": MV, "io.modelcontextprotocol/clientCapabilities": {}}

    def modern(name, method, params=None, rid=1, mname=None, **hk):
        p = dict(params or {})
        if "_meta" not in p:
            p["_meta"] = META
        body = {"jsonrpc": "2.0", "id": rid, "method": method, "params": p}
        hdr = {"Mcp_Protocol_Version": MV, "Mcp_Method": method}
        if mname is not None:
            hdr["Mcp_Name"] = mname
        hdr.update(hk)
        return req(name, "POST", H(**hdr), body)

    modern("m_tools_list", "tools/list")
    modern("m_ping", "ping")
    modern("m_initialize", "initialize", {"protocolVersion": MV, "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}})
    modern("m_foo", "foo/bar")
    modern("m_call_lt", "tools/call", {"name": "list_templates", "arguments": {"page": 1}}, mname="list_templates")
    modern("m_call_rich", "tools/call", {"name": "get_job_status", "arguments": {"id": "rich"}}, mname="get_job_status")
    modern("m_call_missing", "tools/call", {"name": "get_job_status", "arguments": {"id": "missing"}}, mname="get_job_status")
    modern("m_call_unknown", "tools/call", {"name": "nope", "arguments": {}}, mname="nope")
    modern("m_call_noname_hdr", "tools/call", {"name": "list_templates", "arguments": {}})
    modern("m_call_badargs", "tools/call", {"name": 5}, mname="5")
    modern("m_name_mismatch", "tools/call", {"name": "list_templates", "arguments": {}}, mname="other")
    modern("m_method_mismatch", "tools/list", Mcp_Method="ping")
    modern("m_unsupported_meta", "tools/list", {"_meta": {"io.modelcontextprotocol/protocolVersion": "2030-01-01", "io.modelcontextprotocol/clientCapabilities": {}}}, Mcp_Protocol_Version="2030-01-01")
    modern("m_meta_missing_caps", "tools/list", {"_meta": {"io.modelcontextprotocol/protocolVersion": MV}})
    modern("m_resources_read", "resources/read", {"uri": "x://y"}, mname="x://y")
    modern("m_with_session", "ping", sid_hdr=None, Mcp_Session_Id="abc")
    modern("m_bad_accept", "ping", Accept="application/json")
    modern("m_sse_only_accept", "ping", Accept="text/event-stream")
    modern("m_server_discover", "server/discover")
    modern("m_resources_list", "resources/list")
    modern("m_resource_templates_list", "resources/templates/list")
    modern("m_prompts_list", "prompts/list")
    modern("m_prompts_get", "prompts/get", {"name": "x"}, mname="x")
    modern("m_set_level", "logging/setLevel", {"level": "info"})
    modern("m_complete", "completion/complete", {"ref": {"type": "ref/prompt", "name": "x"}, "argument": {"name": "a", "value": "b"}})
    modern("m_call_noname", "tools/call", {"arguments": {}})
    modern("m_tools_list_cursor", "tools/list", {"cursor": 5})
    modern("m_call_text", "tools/call", {"name": "upload_files", "arguments": {"files": [{"filename": "text.txt", "content_base64": "aGk="}]}}, mname="upload_files")
    modern("m_call_list", "tools/call", {"name": "upload_files", "arguments": {"files": [{"filename": "list.txt", "content_base64": "aGk="}]}}, mname="upload_files")
    modern("m_call_unicode", "tools/call", {"name": "upload_files", "arguments": {"files": [{"filename": "unicode.txt", "content_base64": "aGk="}]}}, mname="upload_files")
    modern("m_str_id", "tools/list", rid="abc")
    modern("m_client_info", "tools/list", {"_meta": dict(META, **{"io.modelcontextprotocol/clientInfo": {"name": "c", "version": "1"}})})
    req("m_get", "GET", H(Mcp_Protocol_Version=MV))
    req("m_delete", "DELETE", H(Mcp_Protocol_Version=MV))
    req("m_parse", "POST", H(Mcp_Protocol_Version=MV), raw="{")
    req("m_batch", "POST", H(Mcp_Protocol_Version=MV), raw='[{"jsonrpc":"2.0","id":1,"method":"ping"}]')
    req("m_notif", "POST", H(Mcp_Protocol_Version=MV), {"jsonrpc": "2.0", "method": "notifications/initialized"})
    req("m_notif_badver", "POST", H(Mcp_Protocol_Version="2030-01-01"), {"jsonrpc": "2.0", "method": "notifications/initialized"})
    req("m_notif_invalid", "POST", H(Mcp_Protocol_Version=MV), {"jsonrpc": "2.0", "method": 5})
    req("m_response", "POST", H(Mcp_Protocol_Version=MV), {"jsonrpc": "2.0", "id": 1, "result": {}})
    req("m_no_auth", "POST", H(token=None, Mcp_Protocol_Version=MV), {"jsonrpc": "2.0", "id": 1, "method": "ping"})
    req("m_bad_ctype", "POST", H(Mcp_Protocol_Version=MV, Content_Type="text/plain"), {"jsonrpc": "2.0", "id": 1, "method": "ping"})
    req("init_basic_auth", "POST", H(token=None, Authorization="Basic abc"), init_body())
    req("init_bad_token", "POST", H(token="pk_invalid"), init_body())
    req("init_bad_accept", "POST", H(Accept="application/json"), init_body())
    req("init_bad_ctype", "POST", H(Content_Type="text/plain"), init_body())
    req("init_bad_origin", "POST", H(Origin="http://evil.example"), init_body())
    req("init_ok_origin", "POST", H(Origin="http://localhost:3000"), init_body())
    req("parse_error", "POST", H(), raw="{not json")
    req("invalid_jsonrpc", "POST", H(), {"foo": 1})
    req("no_session_tools_list", "POST", H(), {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    req("unknown_session", "POST", H(sid="deadbeef"), {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    req("put", "PUT", H())
    req("get_no_session", "GET", H())
    req("init_2024", "POST", H(), init_body("2024-11-05"))
    req("init_2025_03", "POST", H(), init_body("2025-03-26"))
    req("init_2025_11", "POST", H(), init_body("2025-11-25"))
    req("init_future", "POST", H(), init_body("2099-01-01"))
    r = req("init", "POST", H(), init_body())
    sid = r.headers["mcp-session-id"]
    req("initialized", "POST", H(sid=sid), {"jsonrpc": "2.0", "method": "notifications/initialized"})
    req("tools_list", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    req("tools_list_str_id", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": "abc", "method": "tools/list"})
    req("other_user_session", "POST", H(token=OTHER, sid=sid), {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    req("missing_session_hdr", "POST", H(), {"jsonrpc": "2.0", "id": 3, "method": "ping"})
    req("ping", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 3, "method": "ping"})
    req("unknown_method", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 4, "method": "foo/bar"})
    req("resources_list", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 5, "method": "resources/list"})
    req("resource_templates_list", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 6, "method": "resources/templates/list"})
    req("prompts_list", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 7, "method": "prompts/list"})
    req("set_level", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 8, "method": "logging/setLevel", "params": {"level": "info"}})
    req("resources_read", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 9, "method": "resources/read", "params": {"uri": "x://y"}})
    req("prompts_get", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 9, "method": "prompts/get", "params": {"name": "x"}})
    req("completion", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 9, "method": "completion/complete", "params": {"ref": {"type": "ref/prompt", "name": "x"}, "argument": {"name": "a", "value": "b"}}})
    req("notif_unknown", "POST", H(sid=sid), {"jsonrpc": "2.0", "method": "notifications/whatever"})
    req("response_msg", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 77, "result": {}})
    req("batch", "POST", H(sid=sid), raw=json.dumps([{"jsonrpc": "2.0", "id": 1, "method": "ping"}]))
    req("reinit_same_session", "POST", H(sid=sid), init_body(rid=50))

    def call(name, tool, args, rid=10, **hk):
        return req(name, "POST", H(sid=sid, **hk), {"jsonrpc": "2.0", "id": rid, "method": "tools/call",
                                                     "params": {"name": tool, "arguments": args}})

    call("lt_page", "list_templates", {"page": 1, "page_size": 5})
    call("ssp_order", "start_standard_presentation", {"n_slides": 3, "content": "C", "files": None, "language": None, "zzz": 1})
    call("stg_order", "start_template_generation", {"name": "T", "slide_image_urls": ["/s1.png"], "pptx_url": "/a.pptx", "fonts": None})
    req("call_meta", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "get_job_status", "arguments": {"id": "task-abc"}, "_meta": {"progressToken": 5}}})
    req("call_name_int", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": 5}})
    req("tools_list_cursor", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"cursor": "abc"}})
    req("tools_list_params_list", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": [1]})
    req("ping_params", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 3, "method": "ping", "params": {"a": 1}})
    req("set_level_bad", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 8, "method": "logging/setLevel", "params": {"level": "loud"}})
    req("subscribe", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 8, "method": "resources/subscribe", "params": {"uri": "x://y"}})
    req("session_bad_pv", "POST", H(sid=sid, Mcp_Protocol_Version="2024-11-05"), {"jsonrpc": "2.0", "id": 3, "method": "ping"})
    req("session_no_pv", "POST", H(sid=sid, Mcp_Protocol_Version=None), {"jsonrpc": "2.0", "id": 3, "method": "ping"})
    req("session_bad_ctype", "POST", H(sid=sid, Content_Type="text/plain"), {"jsonrpc": "2.0", "id": 3, "method": "ping"})
    req("session_bad_accept", "POST", H(sid=sid, Accept="application/json"), {"jsonrpc": "2.0", "id": 3, "method": "ping"})
    req("session_parse_error", "POST", H(sid=sid), raw="{")
    call("lt_default_false", "list_templates", {"default": False})
    call("lt_default_true", "list_templates", {"default": True})
    call("lt_none", "list_templates", {})
    call("lt_nulls", "list_templates", {"default": None, "page": None})
    call("lt_bad_type", "list_templates", {"page": "x"})
    call("lt_extra", "list_templates", {"bogus": 1})
    call("lt_page_str_num", "list_templates", {"page": "2"})
    req("lt_no_args", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "list_templates"}})
    call("lt_xfwd", "list_templates", {}, X_Forwarded_Host=None, X_Forwarded_Proto=None, User_Agent="ua/1", X_Custom="c")
    call("uf_ok", "upload_files", {"files": [{"filename": "notes.txt", "content_base64": "aGk="}]})
    call("uf_empty", "upload_files", {"files": []})
    call("uf_missing", "upload_files", {})
    call("uf_text", "upload_files", {"files": [{"filename": "text.txt", "content_base64": "aGk="}]})
    call("uf_list", "upload_files", {"files": [{"filename": "list.txt", "content_base64": "aGk="}]})
    call("uf_500", "upload_files", {"files": [{"filename": "boom.txt", "content_base64": "aGk="}]})
    call("uf_500_empty", "upload_files", {"files": [{"filename": "empty.txt", "content_base64": "aGk="}]})
    call("uf_unicode", "upload_files", {"files": [{"filename": "unicode.txt", "content_base64": "aGk="}]})
    call("uf_wrong_item", "upload_files", {"files": [{"filename": 3}]})
    call("uta", "upload_template_assets", {"pptx": {"filename": "d.pptx", "content_base64": "aGk="}, "fonts": []})
    call("stg", "start_template_generation", {"pptx_url": "/a.pptx", "slide_image_urls": ["/s1.png"], "name": "T"})
    call("ssp", "start_standard_presentation", {"content": "C", "n_slides": 3, "language": "English", "export_as": "pptx", "files": ["/f"]})
    call("ssp_min", "start_standard_presentation", {"content": "C"})
    call("smart", "start_smart_presentation", {"content": "C", "n_slides": 3, "export_as": "pdf"})
    call("smart_min", "start_smart_presentation", {"content": "C"})
    call("gjs", "get_job_status", {"id": "task-abc"})
    call("gjs_missing", "get_job_status", {"id": "missing"})
    call("gjs_slash", "get_job_status", {"id": "a/b c?d"})
    call("gjs_noid", "get_job_status", {})
    call("unknown_tool", "no_such_tool", {})
    req("call_no_name", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {}})
    req("call_args_list", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "get_job_status", "arguments": [1]}})
    req("get_bad_accept", "GET", H(sid=sid, Accept="application/json"))
    req("delete_no_session", "DELETE", H())
    req("delete", "DELETE", H(sid=sid))
    req("after_delete", "POST", H(sid=sid), {"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
    req("delete_again", "DELETE", H(sid=sid))
    req("trailing_slash", "POST", H(), init_body(), path="/mcp/")
    return cases


async def protocol_dump(mode):
    os.environ["PRESENTATION_GENERATION_MODE"] = mode
    client = httpx2.AsyncClient(base_url=m.MCP_API_BASE_URL, transport=httpx2.MockTransport(api_handler))
    mcp = m.create_mcp_server(client, name="Presenton API (OpenAPI)")
    tools = await mcp.list_tools()
    return {
        "instructions": m.get_mcp_instructions(mode),
        "tools": [t.to_mcp_tool().model_dump(by_alias=True, exclude_none=True, mode="json") for t in tools],
    }


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    for mode in ("both", "standard", "smart"):
        with open(os.path.join(out, f"protocol_{mode}.json"), "w") as f:
            json.dump(asyncio.run(protocol_dump(mode)), f, ensure_ascii=False, indent=1)
            f.write("\n")
    server, port = start("both")
    try:
        cases = run_cases(port)
    finally:
        server.should_exit = True
    with open(os.path.join(out, "wire_cases.json"), "w") as f:
        json.dump(cases, f, ensure_ascii=False, indent=1)
        f.write("\n")


if __name__ == "__main__":
    main()
