"""Sample the PSS/RSS of every Chromium process (summed over the process
tree) while exports run, e.g. during a parity scenario:

    python3 tools/export/measure-chromium.py --seconds 600 --until-idle 70 [--server-pid PID] > chromium-mem.json &
    TEMPLATES_DIR=... bash tools/new-stack/check.sh 00-setup 10-provider-settings 54-generate-smart

Reports the peak summed PSS and RSS, how long Chromium ran, and whether all
Chromium processes were gone `--until-idle` seconds after the last one was seen
busy (the server's idle timeout is 60 s).
"""
import argparse
import json
import os
import time

PROFILE_MARKER = b"chromium-profile-"  # the server's throw-away profile dirs


def chromium_pids(server_pid=None):
    """Browsers started by presenton-browser (their profile dir names it) and
    all their descendants; other Chromium instances on the machine are ignored."""
    parent = {}
    roots = []
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            with open(f"/proc/{pid}/stat") as f:
                stat = f.read()
            with open(f"/proc/{pid}/cmdline", "rb") as f:
                cmd = f.read()
        except OSError:
            continue
        parent[int(pid)] = int(stat[stat.rindex(")") + 2:].split()[1])
        argv0 = cmd.split(b"\0", 1)[0]
        if b"chrom" in argv0 and PROFILE_MARKER in cmd and b"--type=" not in cmd and (server_pid is None or PROFILE_MARKER + str(server_pid).encode() + b"-" in cmd):
            roots.append(int(pid))
    out = set(roots)
    changed = True
    while changed:
        changed = False
        for pid, ppid in parent.items():
            if ppid in out and pid not in out:
                out.add(pid)
                changed = True
    return sorted(out)


def process_kind(pid):
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as f:
            raw = f.read()
        # Chromium children rewrite their title into one space-joined string.
        args = raw.replace(b"\0", b" ").split()
    except OSError:
        return "?"
    for a in args:
        if a.startswith(b"--type="):
            kind = a[7:].decode()
            for b in args:
                if b.startswith(b"--utility-sub-type="):
                    kind += ":" + b.split(b".")[-1].decode()
            return kind
    return "browser" if args and b"chrom" in args[0] else "other"


def rollup(pid):
    pss = rss = 0
    try:
        with open(f"/proc/{pid}/smaps_rollup") as f:
            for line in f:
                if line.startswith("Pss:"):
                    pss = int(line.split()[1])
                elif line.startswith("Rss:"):
                    rss = int(line.split()[1])
    except OSError:
        pass
    return pss, rss


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seconds", type=float, default=600)
    ap.add_argument("--until-idle", type=float, default=70, help="stop this long after Chromium disappeared")
    ap.add_argument("--server-pid", type=int, help="only browsers this server process launched")
    ap.add_argument("--interval", type=float, default=0.05)
    a = ap.parse_args()
    start = time.time()
    peak_pss = peak_rss = 0
    first_seen = last_seen = None
    max_procs = 0
    peak_kinds = {}
    while time.time() - start < a.seconds:
        pids = chromium_pids(a.server_pid)
        now = time.time()
        if pids:
            pss = rss = 0
            kinds = {}
            for p in pids:
                x, y = rollup(p)
                pss += x
                rss += y
                kinds.setdefault(process_kind(p), []).append(round(x / 1024))
            if pss > peak_pss:
                peak_kinds = kinds
            peak_pss, peak_rss = max(peak_pss, pss), max(peak_rss, rss)
            max_procs = max(max_procs, len(pids))
            first_seen = first_seen or now
            last_seen = now
        elif last_seen and now - last_seen > a.until_idle:
            break
        time.sleep(a.interval)
    print(json.dumps({
        "peak_pss_mb": round(peak_pss / 1024, 1),
        "peak_rss_mb": round(peak_rss / 1024, 1),
        "max_processes": max_procs,
        "at_peak_pss_mb_by_kind": peak_kinds,
        "chromium_alive_s": round((last_seen - first_seen), 1) if first_seen else 0,
        "processes_left": len(chromium_pids(a.server_pid)),
    }, indent=1))


if __name__ == "__main__":
    main()
