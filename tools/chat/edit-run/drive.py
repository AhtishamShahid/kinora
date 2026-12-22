"""Send each turn of turns.json as a chat message and record the replies
plus the final state of both decks."""
import json
import sqlite3
import sys
import urllib.error
import urllib.request

BASE, WD, TURNS = sys.argv[1], sys.argv[2], sys.argv[3]
db = sqlite3.connect(WD + "/appdata/fastapi.db")


def uid(h):
    return f"{h[:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:]}"


decks = {
    "standard": uid(db.execute("select id from presentations where generation_mode='standard'").fetchone()[0]),
    "smart": uid(db.execute("select id from presentations where generation_mode='smart'").fetchone()[0]),
}


def req(method, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(BASE + path, data=data, method=method,
                               headers={"Content-Type": "application/json"} if data else {})
    try:
        with urllib.request.urlopen(r, timeout=600) as resp:
            st, text = resp.status, resp.read().decode()
    except urllib.error.HTTPError as e:
        st, text = e.code, e.read().decode()
    try:
        return {"status": st, "body": json.loads(text) if text else ""}
    except ValueError:
        return {"status": st, "body": text}


out = {"turns": []}
for turn in json.load(open(TURNS)):
    deck = turn.get("deck", "standard")
    body = {"presentation_id": decks[deck], "message": turn["message"]}
    if deck == "smart":
        body["presentation_type"] = "smart"
    out["turns"].append(req("POST", "/api/v1/ppt/chat/message", body))
for deck, pid in decks.items():
    out[deck] = req("GET", f"/api/v1/ppt/presentation/{pid}")
print(json.dumps(out, indent=1, ensure_ascii=False))
