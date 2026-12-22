#!/usr/bin/env python3
"""Differential fixtures for the Rust ports of codex, community and image
generation helpers: runs the old stack's own Python functions on fixed inputs
and stores inputs + outputs under crates/presenton-server/tests/fixtures/.

Usage (old stack venv):
    <venv>/bin/python tools/ported/make_fixtures.py <upstream>/servers/fastapi
"""
from __future__ import annotations

import copy
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates/presenton-server/tests/fixtures"


def dump(name: str, data) -> None:
    path = OUT / name
    path.write_text(json.dumps(data, indent=1, ensure_ascii=False) + "\n")
    print("wrote", path.relative_to(ROOT))


def codex_catalog() -> None:
    from fastapi import HTTPException
    from services.codex_models import capability_overrides, parse_catalog

    inputs = [
        {"models": []},
        {"models": [
            {"slug": "b", "display_name": "B", "visibility": "list", "priority": 2,
             "supported_reasoning_levels": [{"effort": "low"}, {"effort": "low"}, {"effort": ""}, "x", {"effort": "ultra"}],
             "context_window": 0, "input_modalities": ["text", 1], "parallel_tool_calls": True,
             "supports_reasoning_summary_parameter": "yes", "description": 5},
            {"slug": "a", "display_name": "A", "visibility": "list", "priority": 2, "context_window": 128000,
             "input_modalities": ["text"], "default_reasoning_level": "high", "description": "d",
             "supported_reasoning_levels": [{"effort": "high"}, {"effort": "minimal"}], "parallel_tool_calls": False},
            {"slug": "c", "display_name": "C", "visibility": "list", "priority": True, "context_window": True},
            {"slug": "hidden", "display_name": "H", "visibility": "hide"},
            {"slug": "z", "display_name": "Z", "visibility": "list", "priority": -1, "context_window": 12.5},
        ]},
        {"models": [{"slug": "a", "display_name": "A", "visibility": "list"}, {"slug": "a", "display_name": "A2", "visibility": "list"}]},
        {"models": [{"slug": " ", "display_name": "A", "visibility": "list"}]},
        {"models": [{"slug": "a", "display_name": "A", "visibility": "list", "supported_reasoning_levels": "low"}]},
        {"models": ["x"]},
        {"models": {}},
        [],
    ]
    cases = []
    for payload in inputs:
        try:
            models = parse_catalog(payload)
        except HTTPException:
            cases.append({"input": payload, "expected": None})
            continue
        cases.append({
            "input": payload,
            "expected": [m.model_dump(mode="json") for m in models],
            "overrides": [capability_overrides(m) for m in models],
        })
    dump("codex_catalog.json", cases)


def codex_oauth() -> None:
    from utils.oauth.openai_codex import get_account_profile, parse_authorization_input
    from utils.oauth import openai_codex
    import base64

    def jwt(payload) -> str:
        enc = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
        return f"{enc(b'{}')}.{enc(json.dumps(payload).encode())}.sig"

    claim = "https://api.openai.com/auth"
    tokens = [
        (jwt({claim: {"chatgpt_account_id": "acc", "chatgpt_plan_type": "FREE "}}), None),
        (jwt({claim: {"chatgpt_account_id": ""}, "https://api.openai.com/profile": {"email": " e@x "}}),
         jwt({"name": "  ", "email": "id@x", claim: {"chatgpt_account_id": "id-acc", "chatgpt_plan_type": "team"}})),
        ("not.a.jwt.at.all", None),
        ("", jwt({"name": "N"})),
    ]
    profiles = []
    for access, id_token in tokens:
        p = get_account_profile(access, id_token)
        profiles.append({"access": access, "id_token": id_token, "expected": p.__dict__})
    inputs = [
        "http://localhost:1455/auth/callback?code=c1&state=s1",
        "https://x/cb?state=s&code=a%2Bb+c",
        "http://x/cb?code=&state=s",
        "c#s#t",
        "code=q&state=r",
        "state=r&code=q&code=z",
        "  raw-code  ",
        "",
        "ftp://x?code=1",
    ]
    parsed = [{"input": i, "expected": parse_authorization_input(i)} for i in inputs]
    url_params = {"challenge": "ch~a.l-l_e", "state": "st", "originator": "pi"}
    original = openai_codex.generate_pkce
    openai_codex.generate_pkce = lambda: ("v", url_params["challenge"])
    import secrets
    orig_hex = secrets.token_hex
    secrets.token_hex = lambda n: "st"
    try:
        url = openai_codex.create_authorization_flow("pi").url
    finally:
        openai_codex.generate_pkce = original
        secrets.token_hex = orig_hex
    dump("codex_oauth.json", {"profiles": profiles, "parse": parsed, "url": {**url_params, "expected": url}})


def presenton_cloud_token() -> None:
    import services.presenton_cloud as cloud

    cloud.get_or_create_auth_secret = lambda: "secret"
    path = OUT / "presenton_cloud_token.txt"
    path.write_text(cloud._encrypt_token("pt_parity_access") + "\n")
    print("wrote", path.relative_to(ROOT))


def community() -> None:
    from services.community_presentations import (
        CommunityPresentationReference, build_community_design_context,
        community_upstream_http_error, merge_reference_fonts,
    )

    bodies = [
        "", "plain failure", '{"detail": "Nope"}', '{"detail": {"message": "  deep   msg "}}',
        '{"error": [1, {"message": "third"}]}', '{"detail": "{\\"x\\": 1}"}', "<!DOCTYPE html><p>x</p>",
        '{"detail": [{"msg": "m"}, "second"]}', "[not json", "x" * 600,
        '{"detail": {"detail": {"detail": {"detail": "too deep"}}}}',
    ]
    errors = []
    for status in (404, 400, 409, 422, 429, 401, 403, 500, 503, 418):
        for body in bodies:
            e = community_upstream_http_error(status, body.encode(), not_found_message="NF")
            errors.append({"status": status, "body": body, "expected_status": e.status_code, "expected_detail": e.detail})
    contexts = []
    for refs in (
        [],
        [{"id": 1, "title": "A", "slides": ["<a1/>", "<a2/>", "<a3/>"], "fonts": {"F": "u1", "G": "u2"}},
         {"id": 2, "title": "B", "slides": ["<b1/>"], "fonts": {"F": "other", "H": "u3"}}],
        [{"id": 3, "title": "Big", "slides": ["x" * 89000, "small", "s2", "s3", "s4", "s5", "s6", "s7"], "fonts": {}},
         {"id": 4, "title": "C", "slides": ["y" * 2000, "z"], "fonts": {}}],
    ):
        objs = [CommunityPresentationReference(id=r["id"], title=r["title"], slides=tuple(r["slides"]), fonts=r["fonts"]) for r in refs]
        contexts.append({"references": refs, "expected": build_community_design_context(objs), "fonts": merge_reference_fonts(objs)})
    dump("community.json", {"errors": errors, "contexts": contexts})


def image_errors() -> None:
    from utils.image_generation_error import normalize_image_generation_error
    from utils.provider_errors import ProviderResponseError

    cases = []
    specs = [
        ("response", 401, '{"error": "bad"}', None),
        ("response", 403, "forbidden", None),
        ("response", 404, "missing", None),
        ("response", 429, "slow down", None),
        ("response", 400, "insufficient_quota", None),
        ("response", 402, "pay", None),
        ("response", 500, "boom", None),
        ("response", 503, "", None),
        ("response", 400, "Your request was rejected by the safety system. moderation_blocked", None),
        ("response", 400, "The model foo does not exist", None),
        ("response", 422, "nope", None),
        ("response", 408, "", None),
        ("response", 502, "invalid_response", None),
        ("response", 400, "maximum context length exceeded", None),
        ("message", None, None, "Image not found at /x/y.png"),
        ("message", None, None, "OPEN_WEBUI_IMAGE_URL environment variable is not set"),
        ("message", None, None, "Incorrect API key provided"),
        ("message", None, None, "Credit balance is too low"),
        ("message", None, None, "Temporary failure in name resolution"),
        ("timeout", None, None, "ComfyUI workflow timed out"),
    ]
    for kind, status, body, message in specs:
        if kind == "response":
            err = ProviderResponseError(status, body)
        elif kind == "timeout":
            err = TimeoutError(message)
        else:
            err = Exception(message)
        n = normalize_image_generation_error(err)
        cases.append({
            "kind": kind, "status": status, "body": body, "message": message,
            "provider": "image provider", "operation": "image generation",
            "expected": {
                "status_code": n.status_code, "detail": n.detail, "error_code": n.error_code,
                "retryable": n.retryable, "provider_code": getattr(n, "provider_code", None),
            },
        })
    dump("image_errors.json", cases)


def image_sizes() -> None:
    from services import image_generation_service as svc

    sizes = [None, (1024, 768), (768, 1024), (1000, 1000), (1920, 1080), (300, 900), (2.5, 0.4), (1280.5, 720.5), (100, 50)]
    models = ["gpt-image-2", "gpt-image-2.5-flare", "other"]
    out = []
    for size in sizes:
        for model in models:
            out.append({
                "size": list(size) if size else None, "model": model,
                "openai": svc._openai_image_size(model, size),
                "gemini": svc._gemini_image_aspect_ratio(size),
                "desired": svc._desired_image_size(size),
            })
    compat = [{"input": v, "expected": svc._configured_openai_compat_image_size(v)}
              for v in ["", "auto", "AUTO ", "1024x1024", "0x10", "1x1", "12345x99", "123456x1", "big"]]
    owui = [{"input": v, "expected": svc.resolve_open_webui_api_base(v)} for v in [
        "http://h:8080", "http://h:8080/", " https://h/api/v1/ ", "http://h/x", "https://h",
    ]]
    dump("image_sizes.json", {"sizes": out, "compat": compat, "open_webui": owui})


def comfyui() -> None:
    from services.image_generation_service import ImageGenerationService

    service = ImageGenerationService("/tmp", config={})
    workflows = [
        ({"6": {"class_type": "CLIPTextEncode", "_meta": {"title": "Input Prompt"}, "inputs": {"text": "old", "clip": ["4", 1]}},
          "5": {"class_type": "EmptyLatentImage", "inputs": {"width": 512, "height": 512, "batch_size": 1}},
          "3": {"class_type": "KSampler", "inputs": {"seed": 5, "noise_seed": "12", "model": ["4", 0]}}}, (1024, 768)),
        ({"1": {"_meta": {"title": " input prompt "}, "inputs": {"a": ["2", 0], "b": [["3", 0]]}},
          "2": {"inputs": {"ckpt_name": "x.safetensors", "foo": 1}},
          "3": {"inputs": {"custom": "c"}},
          "9": {"class_type": "EmptySD3LatentImage", "inputs": {"width": ["1", 0], "height": 512}}}, (300.5, 200.5)),
        ({"nodes": [{"id": 7, "_meta": {"title": "Input Prompt"}, "inputs": {"prompt": "p"}},
                    {"id": 8, "title": "Image Size", "inputs": {"width": 10, "height": 20}}],
          "k": {"inputs": {"seed": ["s", 0]}}, "s": {"inputs": {"value": 3, "other": "x"}}}, None),
        ({"x": {"inputs": {"text": "t"}}}, (10, 10)),
        ({"1": {"_meta": {"title": "Input Prompt"}, "inputs": {"a": 1}},
          "2": {"inputs": {"seed": True, "my-seed": "-4", "Seed": 2.5}}}, (64, 64)),
        ({"1": {"_meta": {"title": "Input Prompt"}, "inputs": {"x": "a", "y": "b"}},
          "k": {"inputs": {"seed": [1, 0]}}, "1b": {"inputs": {"seed": 4}}}, None),
    ]
    cases = []
    for workflow, size in workflows:
        wf = copy.deepcopy(workflow)
        error = None
        try:
            service._inject_prompt_into_workflow(wf, "PROMPT")
        except ValueError as e:
            error = str(e)
        resized = service._inject_target_size_into_workflow(wf, size)
        counter = iter(range(1000, 10000))
        service._generate_comfyui_seed = lambda: next(counter)
        seeds = service._inject_random_seeds_into_workflow(wf)
        cases.append({"workflow": workflow, "size": list(size) if size else None, "prompt_error": error,
                      "resized": resized, "seeds": seeds, "expected": wf})
    dump("comfyui.json", cases)


def main() -> None:
    upstream = Path(sys.argv[1]).resolve()
    sys.path.insert(0, str(upstream))
    os.chdir(upstream)
    OUT.mkdir(parents=True, exist_ok=True)
    codex_catalog()
    codex_oauth()
    presenton_cloud_token()
    community()
    image_errors()
    image_sizes()
    comfyui()


if __name__ == "__main__":
    main()
