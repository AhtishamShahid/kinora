import json, sys, urllib.request, uuid
B = sys.argv[1]; FIX = sys.argv[2]; OUT = sys.argv[3]
def req(method, path, body=None, raw=None, ctype="application/json"):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    r = urllib.request.Request(B + path, data=data, method=method, headers={"Content-Type": ctype} if data else {})
    try:
        with urllib.request.urlopen(r, timeout=300) as resp:
            return resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()
print(req("PUT", "/api/v1/admin/provider-settings", {"LLM": "custom", "CUSTOM_LLM_URL": "http://127.0.0.1:12999/v1", "CUSTOM_LLM_API_KEY": "x", "CUSTOM_MODEL": "mock-model", "DISABLE_IMAGE_GENERATION": True, "WEB_GROUNDING": False})[0])
bnd = uuid.uuid4().hex
content = open(FIX + "/notes.txt", "rb").read()
body = (f"--{bnd}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"notes.txt\"\r\nContent-Type: text/plain\r\n\r\n").encode() + content + f"\r\n--{bnd}--\r\n".encode()
s, up = req("POST", "/api/v1/ppt/files/upload", raw=body, ctype=f"multipart/form-data; boundary={bnd}")
print("upload", s, up)
s, gen = req("POST", "/api/v1/ppt/presentation/generate", {"content": "Coffee chat deck", "n_slides": 3, "template": "general", "export_as": "pptx"})
print("generate", s, gen[:300])
s, sp = req("POST", "/api/v1/ppt/presentation/create", {"content": "Smart chat", "n_slides": 2, "generation_mode": "smart"})
print("create", s)
csp = json.loads(sp)["id"]
print(req("GET", f"/api/v1/ppt/outlines/stream/{csp}")[0])
print(req("GET", f"/api/v1/ppt/presentation/stream/{csp}")[0])
json.dump({"att": json.loads(up)[0], "cp": json.loads(gen)["presentation_id"], "csp": csp}, open(OUT, "w"))
