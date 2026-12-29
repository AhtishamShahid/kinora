#!/usr/bin/env python3
"""Give every item of parity.toml its status and the tests that cover it.

`contract:` tests are scenarios recorded from the old stack: `api:` and `next:` routes (method + path), `mount:`
static mounts (path prefix), `mcp:` tools (`tools/call` with that name) and some features. `ui:` are specs of
tools/ui-suite, recorded from the old UI. `rust:` are tests of this repository; those of RECORDED compare with
output of the old stack.

verified: a test compares with the old stack. ported: in the program, and no test compares it. dropped: left
out on purpose, `note` says why. todo: none of these. Run it again after a change; it fails on a test that is gone."""
import json, re, tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
inv_path = ROOT / "parity/parity.toml"
items = tomllib.loads(inv_path.read_text())["item"]
for item in items:
    item["tests"] = [t for t in item.get("tests", []) if t.startswith("golden:")]
    item.pop("note", None)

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

SERVER, LLM = "crates/kinora-server", "crates/kinora-llm/tests/fixtures.rs"
# Tests of this repository that compare with output recorded from the old stack.
RECORDED = {
    LLM, f"{SERVER}/src/generation/web_search.rs", f"{SERVER}/src/image_generation/mod.rs", f"{SERVER}/src/codex/models.rs",
    f"{SERVER}/src/auth/mod.rs", f"{SERVER}/src/auth/password.rs", f"{SERVER}/tests/migrations.rs", f"{SERVER}/tests/icons.rs",
    f"{SERVER}/src/generation/webrouter/tests.rs",
}
PROVIDERS = ["openai", "deepseek", "google-gemini", "vertex-ai", "azure-openai", "amazon-bedrock", "openrouter-with-routing-options",
             "fireworks", "together", "cerebras", "anthropic", "litellm", "lm-studio"]
MORE_TESTS = {
    **{f"llm:{name}": [f"rust:{LLM}", "ui:settings"] for name in PROVIDERS},
    "llm:reasoning-mode-effort-budget-max-tokens-profile": [f"rust:{LLM}", f"rust:{SERVER}/src/codex/models.rs", "ui:settings"],
    "generation:web-search-grounding-native-11-providers":
        [f"rust:{SERVER}/src/generation/web_search.rs", f"rust:{SERVER}/src/generation/webrouter/tests.rs", "ui:settings"],
    "generation:presentation-generation-mode-both-standard-smart-gating": [],
    "generation:image-generation-per-slide-parallel-option": ["contract:51-generate-ui-standard"],
    "generation:semantic-icon-search": [f"rust:{SERVER}/tests/icons.rs"],
    "images:gpt-image-2-2-5-variants": ["contract:43-images", f"rust:{SERVER}/src/image_generation/mod.rs"],
    "images:gemini-flash-image": ["contract:43-images", f"rust:{SERVER}/src/image_generation/mod.rs"],
    "images:nano-banana-pro": [f"rust:{SERVER}/src/image_generation/mod.rs"],
    "editor:text-editing-with-runs-font-size-b-i-u-colour-spacing-line-height": ["ui:editor-text"],
    "editor:bullets-text-list": ["ui:editor-text"],
    "editor:latex-equations": ["ui:editor-text", "ui:editor-insert"],
    "editor:text-autofit": ["ui:editor-text"],
    "editor:image-fit-focus-crop-flip-opacity-radius-replace": ["ui:editor-images"],
    "editor:image-picker-stock-search-ai-generate-uploads": ["ui:editor-images", "ui:editor-generate"],
    "editor:icon-search-weight-change-recolour": ["ui:editor-images"],
    "editor:shapes-fill-stroke-dash-shadow-transform-panel": ["ui:editor-shapes"],
    "editor:tables-editing-and-presets": ["ui:editor-tables", "ui:editor-insert"],
    "editor:charts-12-types-and-data-editor": ["ui:editor-charts"],
    "editor:infographics-all-types": ["ui:editor-infographics", "ui:editor-infographics-a", "ui:editor-infographics-b", "ui:editor-infographics-c"],
    "editor:insert-palette-incl-22-image-frames-and-template-blocks": ["ui:editor-insert"],
    "editor:design-variables": ["ui:editor-layout"],
    "editor:selection-multi-select-drag-resize-rotate-guides": ["ui:editor-select"],
    "editor:layering-shortcuts-group-ungroup": ["ui:editor-select"],
    "editor:clipboard-custom-mime-text-prefix-localstorage": ["ui:editor-save"],
    "editor:undo-redo-per-surface-and-deck-30": ["ui:editor-save", "ui:editor-list"],
    "editor:keyboard-shortcuts-and-help-dialog": ["ui:editor-select", "ui:editor-page"],
    "editor:slide-sidebar-reorder-add-duplicate-move-delete": ["ui:editor-list"],
    "editor:blank-slide-with-ai-prompt": ["ui:editor-list", "ui:chat"],
    "editor:speaker-notes": ["ui:editor-page", "ui:slideshow"],
    "editor:autosave-1s-debounce-diff-patch": ["ui:editor-save"],
    "editor:theme-colours-and-fonts": ["ui:app", "ui:editor-text"],
    "editor:smart-html-slide-editing-and-selection-overlay": ["ui:smart"],
    "editor:present-mode-keys-fullscreen-grid-notes": ["ui:slideshow"],
    "chat:streaming-chat-with-tool-activity": ["ui:chat", "contract:56-chat"],
    "chat:context-budget": [],
    "chat:memory-recall-mem0-parity": ["contract:56-chat"],
    "chat:context-tags-from-selection": ["ui:chat", "ui:smart"],
    "templates:browse-preview-copy-to-custom-clone-delete": ["ui:templates", "contract:60-templates"],
    "app:dashboard-grid-list-open-delete-duplicate": ["ui:dashboard"],
    "app:legacy-v1-presentations-list-delete": ["ui:app"],
    "app:community-browse-filter-preview-use": ["ui:community"],
    "app:settings-all-provider-forms": ["ui:settings"],
    "app:onboarding-wizard": ["ui:first-run"],
    "app:i18n-en-de-ar-with-rtl": ["ui:languages"],
    "auth:owner-isolation-of-every-resource": ["contract:48-auth-admin-extras"],
    "auth:disable-auth-single-user-mode": ["single-user:00-single-user"],
    "auth:reset-auth-auth-override-from-env": [f"rust:{SERVER}/tests/accounts.rs"],
    "auth:legacy-pbkdf2-hash-upgrade": [f"rust:{SERVER}/src/auth/password.rs", f"rust:{SERVER}/tests/accounts.rs"],
    "ops:alembic-database-adoption": [f"rust:{SERVER}/tests/migrations.rs"],
    "ops:body-limits-100-110-145-mb-with-json-413": [f"rust:{SERVER}/tests/web_ui.rs"],
    "ops:userconfig-json-from-env-atomic-0600-bak": [f"rust:{SERVER}/src/bootstrap.rs", f"rust:{SERVER}/src/user_config.rs"],
    "ops:fail-pending-async-tasks-on-restart": [],
    "desktop:single-instance": [],
    "desktop:in-app-backend": [f"rust:{SERVER}/src/auth/desktop.rs"],
    "desktop:external-links-open-in-browser": [],
    "desktop:export-to-downloads-dialog": [],
    "desktop:update-notifications": ["rust:crates/kinora-desktop/src/update.rs"],
}
DROPPED = {
    "feature:documents:document-preview-and-edit-page": "nothing in the old UI leads to it, and opened by address it has no documents",
    "feature:templates:template-converter-clis": "scripts for the old project's own template files, not part of the app",
    "feature:export:font-embedding-where-permitted": "the old stack does not embed fonts in .pptx either (docs/export-design.md); PDFs have theirs",
    "feature:app:mixpanel-telemetry-gated": "no telemetry",
    "feature:app:sentry": "reports would go to the old project (docs/desktop.md, D14)",
    "feature:auth:desktop-token-and-origin-guard": "deviation desktop-auth-token: the app has a stricter session of its own",
    "feature:ops:sqlite-postgres-mysql-via-database-url": "SQLite only",
    "feature:ops:start-ollama-install-and-spawn": "the image does not install programs when it starts; run Ollama beside it and set OLLAMA_URL",
    "feature:ops:startup-banner": "decoration",
    "feature:desktop:installers-dmg-mas-nsis-msix-appimage-deb": "dmg, nsis, AppImage and deb are made; the two for the stores wait for a decision (docs/desktop.md, D20)",
    "env:DB_POOL_PRE_PING": "for PostgreSQL and MySQL",
    "env:EXPORT_PACKAGE_ROOT": "there is no export-core",
    "env:KINORA_DESKTOP_TOKEN": "deviation desktop-auth-token",
    "env:MEM0_HISTORY_DB_PATH": "the old stack only writes this file, never reads it",
    **{f"env:LITEPARSE_{name}": "there is no LiteParse and no Node" for name in ["NODE_BINARY", "RUNNER_OUTPUT", "RUNNER_PATH"]},
    "env:LITEPARSE_OCR_SERVER_URL": "text recognition runs in the server itself (tesseract)",
    **{f"env:MEM0_LLM_{name}": "the old stack configures this model but never calls it" for name in ["API_KEY", "BASE_URL", "MODEL"]},
}
features = {i["id"].removeprefix("feature:"): i for i in items if i["id"].startswith("feature:")}
for name, tests in MORE_TESTS.items():
    for test in tests:
        mark(features[name], test)

# Variables: read by the program, set by a scenario or used in a test.
sources, rust_tests = {}, {}
for path in sorted(ROOT.glob("crates/kinora-*/**/*.rs")):
    if "target" in path.parts:
        continue
    name, text = str(path.relative_to(ROOT)), path.read_text()
    code, _, tests = text.partition("#[cfg(test)]\nmod tests {") if "/src/" in name and not name.endswith("tests.rs") else ("", "", text)
    sources[name], rust_tests[name] = re.sub(r"(?m)^\s*//.*$", "", code), tests
scenarios = {p.stem: p.read_text() for p in sorted((ROOT / "parity/scenarios").glob("*.json"))}
for item in (i for i in items if i["id"].startswith("env:")):
    quoted = f'"{item["id"][4:]}"'
    item["used"] = any(quoted in code for code in sources.values())
    if item["used"]:
        for name, text in scenarios.items():
            if quoted in text:
                mark(item, f"contract:{name}")
        for name, text in rust_tests.items():
            if quoted in text:
                mark(item, f"rust:{name}")

passing = {l.strip() for l in (ROOT / "tools/new-stack/passing.txt").read_text().splitlines() if l.strip() and l[0] != "#"}


def recorded(test):
    kind, name = test.split(":", 1)
    path = {"contract": f"parity/scenarios/{name}.json", "single-user": f"parity/scenarios-single-user/{name}.json",
            "ui": f"tools/ui-suite/tests/{name}.spec.js", "rust": name, "golden": "goldens"}[kind]
    if not (ROOT / path).exists():
        raise SystemExit(f"{test}: there is no {path}")
    return name in passing if kind == "contract" else name in RECORDED if kind == "rust" else True


for item in items:
    used = item.pop("used", item["id"].startswith("feature:") and item["id"][8:] in {**MORE_TESTS, **FEATURE_TESTS})
    if note := DROPPED.pop(item["id"], None):
        item.update(status="dropped", tests=[], note=note)
    elif any([recorded(t) for t in item["tests"]]):
        item["status"] = "verified"
    else:
        item["status"] = "ported" if used or item["tests"] else "todo"
if DROPPED:
    raise SystemExit(f"not in the inventory: {sorted(DROPPED)}")

header = ["# Kinora parity inventory. Generated by tools/inventory/gen_parity.py; status, tests and note by link_scenarios.py, which",
          "# also says what they mean: verified | ported | dropped | todo."]
out = header + [""]
for i in items:
    out += ["[[item]]"] + [f"{k} = {json.dumps(i.get(k, [] if k == 'tests' else ''))}" for k in ("id", "area", "desc", "status", "tests")] + ([f"note = {json.dumps(i['note'])}"] if "note" in i else []) + [""]
inv_path.write_text("\n".join(out))
counts = {}
for item in items:
    counts.setdefault(item["status"], []).append(item["id"])
print(*(f"{status}: {len(ids)}" for status, ids in sorted(counts.items())), sep="\n")
print(*counts.get("todo", []), sep="\n")
