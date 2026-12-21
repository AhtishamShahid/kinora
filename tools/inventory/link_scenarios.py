#!/usr/bin/env python3
"""Mark parity.toml items covered by contract scenarios as status=harness and attach the test name.

Covers `api:` and `next:` routes (method + path), `mount:` static mounts (path prefix) and
`mcp:` tools (`tools/call` with that tool name)."""
import json, re, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
inv_path = ROOT / "parity/parity.toml"
items = tomllib.loads(inv_path.read_text())["item"]

def route_regex(path):
    return re.compile("^" + re.sub(r"\\\{[^}]+\\\}", "[^/]+", re.escape(path)) + "$")

routes = [(i, i["id"].split(":", 1)[1].split(" ", 1)) for i in items if i["id"].startswith(("api:", "next:"))]
compiled = [(i, m, route_regex(p)) for i, (m, p) in routes]
mounts = [(i, i["id"].split(":", 1)[1] + "/") for i in items if i["id"].startswith("mount:")]
tools = {i["id"].split(":", 1)[1]: i for i in items if i["id"].startswith("mcp:")}


def mark(item, test):
    item.setdefault("tests", [])
    if test not in item["tests"]:
        item["tests"].append(test)
    if item.get("status", "todo") == "todo":
        item["status"] = "harness"

for sc in sorted((ROOT / "parity/scenarios").glob("*.json")):
    data = json.loads(sc.read_text())
    for step in data["steps"]:
        path = re.sub(r"\$\{[^}]+\}", "X", step["path"].split("?")[0])
        test = f"contract:{data['name']}"
        for item, method, rx in compiled:
            if method == step["method"] and rx.match(path):
                mark(item, test)
        for item, prefix in mounts:
            if path.startswith(prefix):
                mark(item, test)
        body = step.get("json") or {}
        if isinstance(body, dict) and body.get("method") == "tools/call":
            if (item := tools.get(body.get("params", {}).get("name"))) is not None:
                mark(item, test)

# Features whose observable behaviour the contract scenarios record end to end.
FEATURE_TESTS = {
    "generation:create-from-prompt": ["51-generate-ui-standard", "52-generate-api-sync"],
    "generation:create-from-uploaded-documents": ["52-generate-api-sync", "58-mcp"],
    "generation:slide-count-language-tone-6-verbosity-3-instructions": ["52-generate-api-sync"],
    "generation:table-of-contents-and-title-slide-toggles": ["52-generate-api-sync", "54-generate-smart"],
    "generation:community-design-references": ["47-community", "54-generate-smart"],
    "generation:standard-template-mode": ["51-generate-ui-standard"],
    "generation:smart-html-mode": ["54-generate-smart"],
    "generation:streamed-outline-generation-sse": ["50-outline-stream", "51-generate-ui-standard"],
    "generation:streamed-slide-generation-with-metrics-sse": ["51-generate-ui-standard", "54-generate-smart"],
    "generation:async-and-sync-api-generation-with-webhooks": ["52-generate-api-sync", "53-generate-api-async-webhooks"],
    "generation:edit-and-derive-api-with-re-export": ["52-generate-api-sync"],
    "generation:smart-regenerate": ["54-generate-smart"],
    "generation:per-slide-ai-edit-template-and-html": ["51-generate-ui-standard", "54-generate-smart"],
    "generation:structured-output-repair-loop-4-retries": ["53-generate-api-async-webhooks"],
    "llm:ollama-incl-model-pull": ["44-provider-discovery"],
    "llm:custom-openai-compatible": ["10-provider-settings", "51-generate-ui-standard"],
    "llm:chatgpt-codex-oauth-sign-in": ["45-codex-auth"],
    "llm:presenton-cloud-account-proxy": ["46-presenton-cloud"],
    "images:pexels": ["43-images"],
    "images:pixabay": ["43-images"],
    "images:comfyui-workflow": ["43-images"],
    "images:open-webui-images": ["43-images"],
    "images:openai-compatible-images": ["43-images"],
    "images:image-provider-test": ["43-images"],
    "documents:pdf-text-extraction": ["41-files-documents"],
    "documents:scanned-pdf-ocr": ["41-files-documents"],
    "documents:docx-docm-odt": ["41-files-documents"],
    "documents:pptx-pptm-odp": ["41-files-documents"],
    "documents:xlsx-xlsm-ods-csv-tsv": ["41-files-documents"],
    "documents:image-ocr": ["41-files-documents"],
    "documents:legacy-format-rejection-messages": ["41-files-documents"],
    "chat:conversations-list-history-delete": ["56-chat"],
    "chat:26-standard-deck-tools": ["56-chat"],
    "chat:7-smart-deck-tools": ["56-chat"],
    "chat:attachments-8-max-char-caps": ["56-chat"],
    "templates:pptx-to-template-wizard-fonts-preview-layouts-blocks": ["57-template-create", "58-mcp"],
    "templates:template-editor-and-ai-layout-generation": ["57-template-create"],
    "export:pdf-export-template-slides": ["51-generate-ui-standard"],
    "export:pptx-export-smart-slides": ["54-generate-smart"],
    "export:pdf-export-smart-slides": ["54-generate-smart", "58-mcp"],
    "export:speaker-notes-in-pptx": ["51-generate-ui-standard"],
    "export:per-user-export-storage-and-download": ["51-generate-ui-standard", "59-next-static"],
    "auth:first-run-admin-setup-428-setup-required": ["00-setup"],
    "auth:login-logout-session-cookie": ["00-setup", "90-logout"],
    "auth:users-admin-crud-and-password-reset": ["20-admin-users", "48-auth-admin-extras"],
    "auth:api-keys-create-reveal-revoke-with-expiry": ["30-api-keys", "48-auth-admin-extras"],
    "ops:owner-scoped-app-data-serving": ["48-auth-admin-extras", "59-next-static"],
}
for item in items:
    for name in FEATURE_TESTS.get(item["id"].removeprefix("feature:"), []):
        mark(item, f"contract:{name}")

header = [l for l in inv_path.read_text().splitlines() if l.startswith("#")]
out = header + [""]
for i in items:
    out += ["[[item]]"] + [f"{k} = {json.dumps(i.get(k, [] if k == 'tests' else ''))}" for k in ("id", "area", "desc", "status", "tests")] + [""]
inv_path.write_text("\n".join(out))
print(sum(1 for i in items if i.get("status") == "harness"), "items now covered by harness")
