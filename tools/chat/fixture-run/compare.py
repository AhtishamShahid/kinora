import os
import json, re, sys
ROOT = "/home/user/presenton-rs"; T = os.environ.get("CHAT_FX_WORK", "/tmp/chat-fx")
U = re.compile(r"[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}")
TS = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?")
def norm(v):
    s = json.dumps(v, sort_keys=True, ensure_ascii=False)
    s = U.sub("<uuid>", s); s = TS.sub("<ts>", s)
    return json.loads(s)
gold = {s["step"]: s for s in json.load(open(ROOT + "/goldens/contract/56-chat.json"))}
out = json.load(open(T + "/chatfx/out.json"))
for k, v in out.items():
    g = gold[int(k)]
    gb = norm(g.get("body")); ob = norm(v["body"])
    if int(k) == 16 and isinstance(ob, dict):
        for d in ob.get("detail", []):
            for x in ("url", "ctx", "input"): d.pop(x, None)
    same = g["status"] == v["status"] and gb == ob
    print("step", k, "OK" if same else f"DIFF status {g['status']} vs {v['status']}")
    if not same and "-v" in sys.argv:
        print("  gold:", json.dumps(gb)[:1500]); print("  ours:", json.dumps(ob)[:1500])
gl = [json.loads(l) for l in open(ROOT + "/goldens/contract/llm-requests.jsonl")]
golden_reqs = [gl[i - 1] for i in (112, 113, 114, 115, 116, 117, 120, 121)]
ours = [json.loads(l) for l in open(T + "/rustwd/rec/requests.jsonl")]
print("llm requests: golden", len(golden_reqs), "ours", len(ours))
for i, (g, o) in enumerate(zip(golden_reqs, ours)):
    gb, ob = norm(g["body"]), norm(o["body"])
    if gb == ob: print("req", i, "OK"); continue
    print("req", i, "DIFF")
    for key in sorted(set(gb) | set(ob)):
        if gb.get(key) != ob.get(key):
            if key == "messages":
                for j, (a, b) in enumerate(zip(gb[key], ob[key])):
                    if a != b:
                        sa, sb = json.dumps(a, ensure_ascii=False), json.dumps(b, ensure_ascii=False)
                        p = next((n for n in range(min(len(sa), len(sb))) if sa[n] != sb[n]), min(len(sa), len(sb)))
                        print(f"  msg {j} @{p}: gold ...{sa[max(0,p-150):p+250]}\n           ours ...{sb[max(0,p-150):p+250]}")
                if len(gb[key]) != len(ob[key]): print("  msg count", len(gb[key]), len(ob[key]))
            else:
                print("  key", key, str(gb.get(key))[:200], "|", str(ob.get(key))[:200])
