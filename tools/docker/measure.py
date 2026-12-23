#!/usr/bin/env python3
"""Resource measurement of the Presenton container image (docs/resources.md).

Starts the parity mock LLM and the image (host network, like
`DOCKER_IMAGE=... tools/new-stack/check.sh`), samples the memory of every
process in the container every 50 ms, and drives the parity scenarios through
parity-harness with a few scenarios cut into phases (generation, template
export, OCR, Smart export, ...), so each phase gets its own peak.

Usage (from the repo root, after `cargo build -p parity-harness -p parity-mock-llm`):
    python3 tools/docker/measure.py --image presenton-rs:latest --out <result.json>

`--binary target/release/presenton` measures a binary on the host instead (no
container; allocators, desktop builds). It needs TEMPLATES_DIR like check.sh.
In a private network namespace several runs fit on one machine:
    unshare -n sh -c 'ip link set lo up; exec python3 tools/docker/measure.py --binary ...'

Needs: a Docker daemon (with --image), ports 5001 and 11999 free on the host. Reads /proc of
the host, so run it as root on the Docker host.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PORT = 5001
MOCK = 11999
MB = 1024 * 1024

# Scenarios in the recording order; (name, [(slice name, first step, last step)]).
PHASES = {
    "41-files-documents": [("documents: report.pdf", 1, 3), ("documents: scanned PDF (OCR)", 4, 6),
                           ("documents: office/tables", 7, 30), ("documents: PNG/JPEG (OCR)", 31, 36),
                           ("documents: rest", 37, None)],
    "51-generate-ui-standard": [("generation (mock LLM, template deck)", 1, 15),
                                ("template export PPTX+PDF (native)", 16, 19), ("template export, Next routes", 20, None)],
    "54-generate-smart": [("Smart generation (mock LLM)", 1, 8), ("Smart export PDF+PPTX (Chromium)", 9, 12),
                          ("Smart regenerate + v2 generate/export", 13, None)],
}
SCENARIOS = ["00-setup", "05-fresh-state", "10-provider-settings", "20-admin-users", "30-api-keys", "40-presentations",
             "41-files-documents", "42-fonts", "43-images", "44-provider-discovery", "45-codex-auth",
             "46-presenton-cloud", "47-community", "48-auth-admin-extras", "50-outline-stream",
             "51-generate-ui-standard", "52-generate-api-sync", "53-generate-api-async-webhooks", "54-generate-smart",
             "56-chat", "57-template-create", "58-mcp", "60-templates", "70-icons-fonts", "80-tasks-webhooks",
             "90-logout"]


def container_pids(init_pid: int) -> list[int]:
    """The container's init process and all its descendants."""
    children: dict[int, list[int]] = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            with open(f"/proc/{d}/stat") as f:
                ppid = int(f.read().rsplit(")", 1)[1].split()[1])
        except OSError:
            continue
        children.setdefault(ppid, []).append(int(d))
    out, todo = [], [init_pid]
    while todo:
        p = todo.pop()
        out.append(p)
        todo.extend(children.get(p, []))
    return out


def proc_mem(pid: int) -> tuple[str, int, int] | None:
    try:
        with open(f"/proc/{pid}/comm") as f:
            comm = f.read().strip()
        rss = pss = 0
        with open(f"/proc/{pid}/smaps_rollup") as f:
            for line in f:
                if line.startswith("Rss:"):
                    rss = int(line.split()[1]) * 1024
                elif line.startswith("Pss:"):
                    pss = int(line.split()[1]) * 1024
        return comm, rss, pss
    except OSError:
        return None


class Sampler(threading.Thread):
    def __init__(self, init_pid: int, interval: float = 0.05):
        super().__init__(daemon=True)
        self.init_pid, self.interval = init_pid, interval
        self.samples: list[dict] = []
        self.stop = threading.Event()

    def run(self) -> None:
        while not self.stop.is_set():
            by: dict[str, list[int]] = {}
            for pid in container_pids(self.init_pid):
                m = proc_mem(pid)
                if m:
                    agg = by.setdefault(m[0], [0, 0, 0])
                    agg[0] += m[1]
                    agg[1] += m[2]
                    agg[2] += 1
            self.samples.append({"t": time.time(), "rss": sum(v[0] for v in by.values()),
                                 "pss": sum(v[1] for v in by.values()), "by": by})
            time.sleep(self.interval)

    def window(self, t0: float, t1: float) -> dict:
        w = [s for s in self.samples if t0 <= s["t"] <= t1] or [min(self.samples, key=lambda s: abs(s["t"] - t1))]
        peak = max(w, key=lambda s: s["rss"])
        return {"seconds": round(t1 - t0, 2), "peak_rss_mb": round(peak["rss"] / MB, 1),
                "peak_pss_mb": round(max(s["pss"] for s in w) / MB, 1),
                "at_peak_mb": {k: round(v[0] / MB, 1) for k, v in sorted(peak["by"].items(), key=lambda kv: -kv[1][0])},
                "processes_at_peak": sum(v[2] for v in peak["by"].values())}

    def now(self) -> dict:
        time.sleep(self.interval * 3)
        s = self.samples[-1]
        return {"rss_mb": round(s["rss"] / MB, 1), "pss_mb": round(s["pss"] / MB, 1),
                "by_mb": {k: round(v[0] / MB, 1) for k, v in s["by"].items()}}


def http_ok(path: str) -> bool:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{PORT}{path}", timeout=2) as r:
            return r.status < 500
    except Exception:
        return False


def main() -> None:
    ap = argparse.ArgumentParser()
    what = ap.add_mutually_exclusive_group(required=True)
    what.add_argument("--image")
    what.add_argument("--binary")
    ap.add_argument("--out", required=True)
    ap.add_argument("--ui-idle", default="60", help="PRESENTON_UI_IDLE_SECONDS for the run")
    ap.add_argument("--settle", type=int, default=0,
                    help="then wait this many seconds (icon model unload: 600) and sample again")
    ap.add_argument("--env", action="append", default=[], help="extra KEY=VALUE for the container")
    args = ap.parse_args()

    wd = Path(tempfile.mkdtemp(prefix="presenton-measure."))
    os.chmod(wd, 0o755)
    for d in ["appdata", "tmp", "out", "rec", "sc"]:
        (wd / d).mkdir()
    result: dict = {"image": args.image} if args.image else {"binary": args.binary}
    mock = subprocess.Popen([str(ROOT / "target/debug/parity-mock-llm"), "--addr", f"127.0.0.1:{MOCK}", "--record-dir",
                             str(wd / "rec"), "--script", "parity/mock/llm-script.json", "--ext",
                             "parity/mock/ext-routes.json"], cwd=ROOT, stdout=open(wd / "mock.log", "w"),
                            stderr=subprocess.STDOUT)
    name = f"presenton-measure-{os.getpid()}"
    env = {"APP_DATA_DIRECTORY": f"{wd}/appdata", "TEMP_DIRECTORY": f"{wd}/tmp",
           "PRESENTON_LISTEN": f"127.0.0.1:{PORT}", "DISABLE_ANONYMOUS_TRACKING": "true",
           "PRESENTON_COMMUNITY_ENABLED": "true",
           "PRESENTON_COMMUNITY_API_URL": f"http://127.0.0.1:{MOCK}/_ext/community",
           "NEXT_PUBLIC_URL": f"http://127.0.0.1:{PORT}", "PARITY_EXT_BASE": f"http://127.0.0.1:{MOCK}/_ext",
           "PARITY_EXT_HOSTS": "api.pexels.com,pixabay.com,api.anthropic.com,openrouter.ai,api.presenton.ai,"
                               "auth.openai.com,chatgpt.com,generativelanguage.googleapis.com,api.openai.com,api.github.com",
           "PRESENTON_UI_IDLE_SECONDS": args.ui_idle,
           # As in the recordings (and check.sh): no userConfig seeding from the env.
           "PRESENTON_USER_CONFIG_FROM_ENV": "false"}
    cmd = ["docker", "run", "-d", "--rm", "--name", name, "--network", "host", "-v", f"{wd}:{wd}"]
    for k, v in env.items():
        cmd += ["-e", f"{k}={v}"]
    for kv in args.env:
        cmd += ["-e", kv]
    result["extra_env"] = args.env
    t_start = time.time()
    server = None
    if args.image:
        subprocess.run(cmd + [args.image], check=True, stdout=subprocess.DEVNULL)
    else:
        upstream = Path(os.environ["TEMPLATES_DIR"]).resolve().parent
        assets = {"PRESENTON_TEMPLATES_DIR": f"{upstream}/templates",
                  "PRESENTON_STATIC_DIR": f"{upstream}/servers/fastapi/static",
                  "PRESENTON_ICON_STORE": f"{ROOT}/crates/presenton-server/data/icons/icons-vectorstore.bin",
                  "PRESENTON_FASTEMBED_ICON_CACHE_DIR": f"{upstream}/servers/fastapi/fastembed_cache",
                  "MEM0_ENABLED": "false"}
        server = subprocess.Popen([args.binary], env={**os.environ, **assets, **env, **dict(kv.split("=", 1) for kv in args.env)},
                                  stdout=open(Path(args.out).with_suffix(".server.log"), "w"), stderr=subprocess.STDOUT)
    try:
        while not http_ok("/api/v1/auth/status"):
            if time.time() - t_start > 60:
                raise SystemExit("server did not start")
            time.sleep(0.02)
        result["startup_seconds"] = round(time.time() - t_start, 2)
        init_pid = server.pid if server else int(subprocess.check_output(["docker", "inspect", "-f", "{{.State.Pid}}", name]).decode())
        sampler = Sampler(init_pid)
        sampler.start()
        time.sleep(5)
        result["idle_after_start"] = sampler.now()

        # Slice scenarios into phases and run them all in one harness session.
        files, bounds = [], []
        for sc_name in SCENARIOS:
            sc = json.loads((ROOT / "parity/scenarios" / f"{sc_name}.json").read_text())
            for label, a, b in PHASES.get(sc_name, [(sc_name, 1, None)]):
                part = dict(sc, name=f"{sc_name}@{a}", steps=sc["steps"][a - 1:b])
                path = wd / "sc" / f"{len(files):03d}.json"
                path.write_text(json.dumps(part))
                files.append(str(path))
                bounds.append(label)
        harness = subprocess.Popen(
            [str(ROOT / "target/debug/parity-harness"), "run", "--base", f"http://127.0.0.1:{PORT}", "--scenarios",
             *files, "--out", str(wd / "out"), "--var", "PASSWORD=admin-password-1",
             "--var", f"MOCK_LLM=http://127.0.0.1:{MOCK}/v1", "--var", f"MOCK=http://127.0.0.1:{MOCK}",
             "--var", f"FIXTURES={ROOT}/parity/fixtures", "--var", f"APPDATA={wd}/appdata",
             "--var", f"TMPDIR={wd}/tmp", "--rec-dir", str(wd / "rec")],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        phases, t_prev, i = [], time.time(), 0
        assert harness.stdout
        hlog = open(Path(args.out).with_suffix(".harness.log"), "w")
        for line in harness.stdout:
            hlog.write(line)
            if "steps ->" in line and i < len(bounds):
                t = time.time()
                phases.append({"phase": bounds[i], **sampler.window(t_prev, t)})
                t_prev, i = t, i + 1
        harness.wait()
        result["phases"] = phases
        result["after_suite"] = sampler.now()
        # Chromium stops after PRESENTON_CHROMIUM_IDLE_SECONDS (60), Node after --ui-idle.
        t0 = time.time()
        while time.time() - t0 < 75 and any(k.startswith("chrome") for k in sampler.now()["by_mb"]):
            time.sleep(1)
        result["after_chromium_idle_stop"] = {**sampler.now(), "seconds_waited": round(time.time() - t0)}
        # The web UI: first page (cold Node start), then a second page.
        t0 = time.time()
        http_ok("/")
        result["ui_first_page_seconds"] = round(time.time() - t0, 2)
        t0 = time.time()
        http_ok("/dashboard")
        result["ui_second_page_seconds"] = round(time.time() - t0, 2)
        result["with_ui_running"] = sampler.now()
        if args.settle:
            time.sleep(args.settle)
            result[f"after_{args.settle}s_idle"] = sampler.now()
        sampler.stop.set()
        result["peak_overall_rss_mb"] = round(max(s["rss"] for s in sampler.samples) / MB, 1)
    finally:
        if not server:
            logs = subprocess.run(["docker", "logs", name], capture_output=True, text=True)
            Path(args.out).with_suffix(".server.log").write_text(logs.stdout + logs.stderr)
        t0 = time.time()
        if server:
            server.terminate()
            server.wait(10)
        else:
            subprocess.run(["docker", "stop", "-t", "10", name], capture_output=True)
        result["stop_seconds"] = round(time.time() - t0, 2)
        mock.terminate()
    Path(args.out).write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps({k: v for k, v in result.items() if k != "phases"}, indent=1))
    for p in result.get("phases", []):
        print(f"{p['phase']:<45} {p['seconds']:>7}s  peak RSS {p['peak_rss_mb']:>7} MB  PSS {p['peak_pss_mb']:>7} MB  {p['at_peak_mb']}")
    shutil.rmtree(wd, ignore_errors=True)


if __name__ == "__main__":
    main()
