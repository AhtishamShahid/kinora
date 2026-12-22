import json, sqlite3, sys, urllib.request
B, WD = sys.argv[1], sys.argv[2]
c = sqlite3.connect(WD + "/appdata/fastapi.db")
def uid(h): return f"{h[:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:]}"
cp = uid(c.execute("select id from presentations where generation_mode='standard'").fetchone()[0])
csp = uid(c.execute("select id from presentations where generation_mode='smart'").fetchone()[0])
import glob
att = glob.glob(WD + "/tmp/*/notes.txt")[0]
def req(method, path, body=None, sse=False):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(B + path, data=data, method=method, headers={"Content-Type": "application/json"} if data else {})
    try:
        with urllib.request.urlopen(r, timeout=300) as resp:
            st, text = resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        st, text = e.code, e.read().decode()
    if sse:
        events = [json.loads(l[6:]) for l in text.split("\n") if l.startswith("data: ")]
        return {"status": st, "body": events}
    try:
        return {"status": st, "body": json.loads(text) if text else ""}
    except Exception:
        return {"status": st, "body": text}
out = {}
out[2] = req("GET", f"/api/v1/ppt/chat/conversations?presentation_id={cp}")
out[3] = req("POST", "/api/v1/ppt/chat/message", {"presentation_id": cp, "message": "CHAT_READ_TOOLS what is on slide 1?"})
conv = out[3]["body"].get("conversation_id") if isinstance(out[3]["body"], dict) else None
out[4] = req("POST", "/api/v1/ppt/chat/message/stream", {"presentation_id": cp, "conversation_id": conv, "message": "CHAT_STREAM_TOOLS and slide 2?"}, sse=True)
out[5] = req("POST", "/api/v1/ppt/chat/message", {"presentation_id": cp, "conversation_id": conv, "message": "CHAT_DELETE remove slide 2", "attachments": [{"file_path": att, "name": "notes.txt"}]})
out[6] = req("GET", f"/api/v1/ppt/presentation/{cp}")
out[7] = req("GET", f"/api/v1/ppt/chat/conversations?presentation_id={cp}")
out[8] = req("GET", f"/api/v1/ppt/chat/history?presentation_id={cp}&conversation_id={conv}")
out[12] = req("POST", "/api/v1/ppt/chat/message", {"presentation_id": csp, "presentation_type": "smart", "message": "CHAT_SMART_TOOLS describe the deck"})
out[13] = req("DELETE", f"/api/v1/ppt/chat/conversation?presentation_id={cp}&conversation_id={conv}")
out[14] = req("GET", f"/api/v1/ppt/chat/history?presentation_id={cp}&conversation_id={conv}")
out[15] = req("POST", "/api/v1/ppt/chat/message", {"presentation_id": "00000000-0000-0000-0000-000000000000", "message": "hi"})
out[16] = req("POST", "/api/v1/ppt/chat/message", {"presentation_id": cp, "message": ""})
print(json.dumps(out, indent=1))
