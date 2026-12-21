"""Test-only shim, loaded via PYTHONPATH by tools/old-stack/start.sh. Never shipped.

Rewrites requests to the hardcoded third-party hosts the old backend talks to so that
they hit the parity mock instead: https://<host>/<path> -> $PARITY_EXT_BASE/<host>/<path>.
This makes Pexels/Pixabay/Anthropic/Google/OpenRouter/presenton.ai/OpenAI-OAuth paths
deterministic and offline. Covers httpx (incl. the OpenAI and Google SDKs) and aiohttp.
"""
import os

_BASE = os.environ.get("PARITY_EXT_BASE", "").rstrip("/")
_HOSTS = {h for h in os.environ.get("PARITY_EXT_HOSTS", "").split(",") if h}


def _rewrite(url: str) -> str:
    from urllib.parse import urlsplit

    parts = urlsplit(url)
    if parts.hostname not in _HOSTS:
        return url
    tail = parts.path + (f"?{parts.query}" if parts.query else "")
    return f"{_BASE}/{parts.hostname}{tail}"


if _BASE and _HOSTS:
    try:
        import httpx

        def _wrap_send(orig):
            def send(self, request, *a, **kw):
                new = _rewrite(str(request.url))
                if new != str(request.url):
                    request.url = httpx.URL(new)
                return orig(self, request, *a, **kw)

            return send

        httpx.Client.send = _wrap_send(httpx.Client.send)
        httpx.AsyncClient.send = _wrap_send(httpx.AsyncClient.send)
    except ImportError:
        pass
    try:
        import aiohttp

        _orig_request = aiohttp.ClientSession._request

        def _request(self, method, str_or_url, *a, **kw):
            return _orig_request(self, method, _rewrite(str(str_or_url)), *a, **kw)

        aiohttp.ClientSession._request = _request
    except ImportError:
        pass
