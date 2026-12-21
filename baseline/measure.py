#!/usr/bin/env python3
"""Reproducible resource baseline of the upstream (Python/Node) Presenton stack.

Produces one JSON document with:
  image   compressed layer sizes of the published container image (registry manifest only,
          no Docker daemon needed)
  disk    on-disk size of the Python venv (top packages) and given node_modules trees
  ram     RSS of the FastAPI backend (idle, after first icon search) and the MCP server

Usage:
  baseline/measure.py --upstream <checkout> --venv <venv-dir> \
      [--node-dir name=path ...] [--image ghcr.io/presenton/presenton:latest] \
      [--skip image,disk,ram] --out baseline/results/<date>.json

RAM is measured on a fresh isolated instance started with tools/old-stack/start.sh
(mem0 disabled, as in a default install without memory).
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from http.cookiejar import CookieJar
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MB = 1024 * 1024


# --- image ------------------------------------------------------------------------------
def registry_layers(image: str, arch: str = "amd64") -> dict:
    host, _, rest = image.partition("/")
    repo, _, tag = rest.partition(":")
    tag = tag or "latest"
    tok_url = f"https://{host}/token?scope=repository:{repo}:pull&service={host}"
    token = json.load(urllib.request.urlopen(tok_url, timeout=30))["token"]
    accept = ", ".join([
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.oci.image.manifest.v1+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ])

    def get(ref: str) -> dict:
        req = urllib.request.Request(f"https://{host}/v2/{repo}/manifests/{ref}",
                                     headers={"Authorization": f"Bearer {token}", "Accept": accept})
        return json.load(urllib.request.urlopen(req, timeout=30))

    m = get(tag)
    if "manifests" in m:
        digest = next(x["digest"] for x in m["manifests"]
                      if x.get("platform", {}).get("architecture") == arch
                      and x.get("platform", {}).get("os") == "linux")
        m = get(digest)
    layers = [x["size"] for x in m["layers"]]
    return {
        "image": image,
        "arch": arch,
        "layers": len(layers),
        "compressed_mb": round(sum(layers) / MB, 1),
        "largest_layers_mb": [round(s / MB, 1) for s in sorted(layers, reverse=True)[:8]],
        "note": "compressed; unpacked size is roughly 2x. Layer->Dockerfile mapping in README.",
    }


# --- disk -------------------------------------------------------------------------------
def du(path: Path) -> int:
    total = 0
    for dirpath, _dirs, files in os.walk(path):
        for f in files:
            try:
                total += os.lstat(os.path.join(dirpath, f)).st_size
            except OSError:
                pass
    return total


def disk(venv: Path, node_dirs: dict[str, Path]) -> dict:
    site = next(venv.glob("lib/python*/site-packages"))
    entries = {}
    for child in site.iterdir():
        if child.name.endswith((".dist-info", ".pth")) or child.name == "__pycache__":
            continue
        entries[child.name] = du(child) if child.is_dir() else child.stat().st_size
    top = sorted(entries.items(), key=lambda kv: -kv[1])[:20]
    return {
        "venv_mb": round(du(venv) / MB, 1),
        "venv_top_packages_mb": {k: round(v / MB, 1) for k, v in top},
        "node_mb": {name: round(du(p) / MB, 1) for name, p in node_dirs.items()},
    }


# --- ram --------------------------------------------------------------------------------
def tree_rss_mb(pid: int) -> float:
    """RSS of a process plus all of its descendants (VmRSS, Linux)."""
    pids, frontier = {pid}, [pid]
    while frontier:
        p = frontier.pop()
        try:
            kids = Path(f"/proc/{p}/task/{p}/children").read_text().split()
        except OSError:
            kids = []
        for k in map(int, kids):
            if k not in pids:
                pids.add(k)
                frontier.append(k)
    kb = 0
    for p in pids:
        try:
            for line in Path(f"/proc/{p}/status").read_text().splitlines():
                if line.startswith("VmRSS:"):
                    kb += int(line.split()[1])
        except OSError:
            pass
    return round(kb / 1024, 1)


def wait_quiet(pid: int, settle: float = 8.0) -> float:
    time.sleep(settle)
    return tree_rss_mb(pid)


def ram(upstream: Path, python: str, workdir: Path, port: int, mcp_port: int) -> dict:
    start = ROOT / "tools/old-stack/start.sh"
    stop = ROOT / "tools/old-stack/stop.sh"
    base = subprocess.run([str(start), str(upstream), python, str(workdir), str(port)],
                          check=True, capture_output=True, text=True).stdout.strip().splitlines()[-1]
    mcp = None
    try:
        api_pid = int((workdir / "api.pid").read_text())
        out = {"api_idle_mb": wait_quiet(api_pid)}

        jar = CookieJar()
        http = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))

        def call(method: str, path: str, body: dict | None = None):
            req = urllib.request.Request(base + path, method=method,
                                         data=json.dumps(body).encode() if body else None,
                                         headers={"content-type": "application/json"})
            return http.open(req, timeout=300).read()

        creds = {"username": "admin", "password": "baseline-password-1"}
        call("POST", "/api/v1/auth/setup", creds)
        call("POST", "/api/v1/auth/login", creds)
        out["api_after_login_mb"] = wait_quiet(api_pid, 2)
        t = time.monotonic()
        call("GET", "/api/v1/ppt/icons/search?" + urllib.parse.urlencode({"query": "growth chart", "limit": 10}))
        out["first_icon_search_s"] = round(time.monotonic() - t, 2)
        out["api_after_icon_search_mb"] = wait_quiet(api_pid, 3)

        mcp = subprocess.Popen([python, "mcp_server.py", "--port", str(mcp_port)],
                               cwd=upstream / "servers/fastapi", stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL)
        out["mcp_idle_mb"] = wait_quiet(mcp.pid, 15)
        out["total_python_mb"] = round(out["api_after_icon_search_mb"] + out["mcp_idle_mb"], 1)
        out["note"] = ("VmRSS incl. children; mem0 disabled; excludes Next.js (~150-250 MB) "
                       "and nginx. Chromium is spawned per export on top of this.")
        return out
    finally:
        if mcp:
            mcp.terminate()
        subprocess.run([str(stop), str(workdir)], check=False)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--upstream", type=Path, required=True)
    ap.add_argument("--venv", type=Path, required=True)
    ap.add_argument("--node-dir", action="append", default=[], metavar="NAME=PATH")
    ap.add_argument("--image", default="ghcr.io/presenton/presenton:latest")
    ap.add_argument("--skip", default="")
    ap.add_argument("--workdir", type=Path, default=Path("/tmp/presenton-baseline"))
    ap.add_argument("--port", type=int, default=8790)
    ap.add_argument("--mcp-port", type=int, default=8791)
    ap.add_argument("--out", type=Path, required=True)
    a = ap.parse_args()
    skip = set(filter(None, a.skip.split(",")))

    upstream_rev = subprocess.run(["git", "-C", str(a.upstream), "rev-parse", "HEAD"],
                                  capture_output=True, text=True).stdout.strip()
    result: dict = {"upstream": upstream_rev, "host": {
        "machine": platform.machine(), "cpus": os.cpu_count(),
        "venv_python": subprocess.run([str(a.venv / "bin/python"), "-V"], capture_output=True,
                                      text=True).stdout.split()[-1]}}
    if "image" not in skip:
        try:
            result["image"] = registry_layers(a.image)
        except Exception as e:  # registry unreachable is not fatal
            result["image"] = {"error": str(e)}
    if "disk" not in skip:
        result["disk"] = disk(a.venv, {k: Path(v) for k, v in (s.split("=", 1) for s in a.node_dir)})
    if "ram" not in skip:
        result["ram"] = ram(a.upstream, str(a.venv / "bin/python"), a.workdir, a.port, a.mcp_port)

    a.out.parent.mkdir(parents=True, exist_ok=True)
    a.out.write_text(json.dumps(result, indent=2) + "\n")
    json.dump(result, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
