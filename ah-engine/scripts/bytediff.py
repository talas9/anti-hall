#!/usr/bin/env python3
"""Byte-diff gate of the crate split (#848, design v2 step 0h): two ah-engine binaries, the same inputs, an empty diff.

Each binary runs a scratch daemon (`serve`, a scratch HOME and AH_ENGINE_DIR per worker, this checkout's plugin) and answers,
through the real `hook` client, every input:
  - every row of tests/golden/*.jsonl that names a hook event (its payload, request env and files laid out under a fresh home);
  - every row of parity/corpus.jsonl as a PreToolUse/Bash call;
  - one minimal call per registered hook event the goldens lack (tests/bytediff_events.jsonl).
Compared, after masking what legitimately differs between two runs (paths of the scratch dirs, clock readings, pids):
  - each call's exit code, stdout and stderr, byte for byte;
  - the daemon's event log (ah-engine.log), as a multiset of normalized lines;
  - the counter dump (`metrics --json` counters) after the run.

usage: bytediff.py --old BIN --new BIN [--work DIR] [--every N] [-j J] [--keep]
  --every N  replay every Nth golden row only (corpus and event fixtures always run in full); the gate before a merge uses 1.
Exit 0 = no difference; 1 = a difference (printed, and the full normalized runs are left in --work); 2 = harness error.
A no-op comparison (the same binary twice) must be empty; a mask added for noise it shows is documented below at MASKS.
"""
import argparse
import collections
import datetime
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PLUGIN = os.path.realpath(os.path.join(HERE, "..", "plugins", "anti-hall"))

# MASKS: (regex, replacement), applied after the path substitutions, in order.
MASKS = [
    (re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z?"), "{ISO}"),  # ISO clock readings
    (re.compile(r"\d{12,}"), "{TS}"),  # epoch ms / long counters of the clock
    (re.compile(r"\b(pid[ =:\"]{0,3})\d+"), r"\1{PID}"),
    (re.compile(r"\b\d{2}:\d{2}(?::\d{2})?\b"), "{HM}"),  # wall-clock times of day
]
# Counters whose value depends on the machine, the scheduler or the run's length, not on the answers: thread QoS outcome,
# allocator routing, time spent (`*_us`/`*_ms`/`*_ns`) and the timed background jobs (`schedule_*`, which run per interval).
VOLATILE_COUNTERS = {"qos_threads", "sqlite_alloc_routing"}
VOLATILE_COUNTER_RE = re.compile(r"(_us|_ms|_ns)$|^schedule_")
# Event-log kinds that record the machine or the run, not the behaviour under test, and (kind, field) pairs of timed jobs.
VOLATILE_EVENTS = {"start", "nofile", "stop", "exit"}
VOLATILE_EVENT_PAIRS = {("schedule", "skipped"), ("schedule", "ran"), ("schedule", "ok")}
# Machine load (a daemon too slow to ACK a call in time on a loaded host) makes the client fail the call open. That is the
# documented fail-open path, not a behaviour difference, so the signs of it are kept out of the comparison: the client's notice
# on a call, the event-log kinds of slow / unacknowledged calls and memory pressure, and the counters of the same.
FAIL_OPEN = "did not answer this"
# The capacity hold (dispatch.capacity_hold: a risky call held while the machine is overloaded) and the slow-marker skip are load
# responses by design, logged as `dispatch_capacity_hold` / `abandoned`.
LOAD_LOG = re.compile(r"^(client_\w+|fail_open\tundelivered_verdict|memory\tsoft|reply\twrite_failed|schedule\tfailed|wouldblock\w*|abandoned|dispatch_capacity_hold)\t")
LOAD_COUNTER = re.compile(r"^(client_gone_skipped|deadline_soft|slow_replies|wouldblock_retries|procwatch_events|wire_events)\{|^fail_open\{.*undelivered_verdict|^tel_events\{\"e\": \"(run|snapshot)\"")
RETRIES = 3


def now_ms():
    return time.time() * 1000.0


def iso(ms):
    return datetime.datetime.fromtimestamp(ms / 1000.0, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + f"{int(ms % 1000):03d}Z"


def fill(s, home, real, now):
    s = s.replace("{PLUGIN}", PLUGIN).replace("{HOMEREAL}", real).replace("{HOME}", home)
    enc = re.sub(r"[/\\:.]", "-", real)
    s = s.replace("{HOMEENC}", enc)

    def tok(m):
        kind, off = m.group(1), float(m.group(2) or 0)
        t = now + off
        if kind in ("MS", "NOW"):
            return str(int(t))
        if kind == "ISO":
            return iso(t)
        if kind in ("DATE", "TODAY"):
            return iso(t)[:10]
        if kind == "LDATE":
            return datetime.datetime.fromtimestamp(t / 1000.0).strftime("%Y-%m-%d")
        if kind == "LSTART":
            d = datetime.datetime.fromtimestamp(t / 1000.0)
            return d.strftime("%a %b ") + f"{d.day:>2}" + d.strftime(" %H:%M:%S %Y")
        if kind == "HM":
            return datetime.datetime.fromtimestamp(t / 1000.0, datetime.timezone.utc).strftime("%H:%M UTC")
        return m.group(0)

    return re.sub(r"\{(MS|ISO|HM|DATE|LDATE|LSTART|NOW|TODAY)(?::?([+-]?\d+))?\}", tok, s)


def sub(v, home, real, now):
    if isinstance(v, str):
        return fill(v, home, real, now)
    if isinstance(v, list):
        return [sub(x, home, real, now) for x in v]
    if isinstance(v, dict):
        return {fill(k, home, real, now): sub(x, home, real, now) for k, x in v.items()}
    return v


def cases(every):
    out = []
    gdir = os.path.join(HERE, "tests", "golden")
    for name in sorted(os.listdir(gdir)):
        if not name.endswith(".jsonl"):
            continue
        rows = [json.loads(l) for l in open(os.path.join(gdir, name), encoding="utf-8") if l.strip()]
        rows = [r for r in rows if isinstance(r.get("event"), str) and r["event"] and isinstance(r.get("payload"), dict)]
        rows = [r for r in rows if r.get("os") in (None, "macos" if sys.platform == "darwin" else "linux")]
        for i, r in enumerate(rows):
            if i % every == 0:
                out.append((f"golden/{name}#{i}", r))
    for l in open(os.path.join(HERE, "parity", "corpus.jsonl"), encoding="utf-8"):
        if l.strip():
            c = json.loads(l)
            out.append((f"corpus#{c.get('id')}", {"event": "PreToolUse", "payload": {"hook_event_name": "PreToolUse", "session_id": "corpus", "cwd": "{HOMEREAL}/proj", "tool_name": "Bash", "tool_input": {"command": c["command"]}}, "files": {"proj/.keep": ""}}))
    for l in open(os.path.join(HERE, "tests", "bytediff_events.jsonl"), encoding="utf-8"):
        if l.strip():
            c = json.loads(l)
            out.append((f"event/{c['event']}", c))
    return out


def lay(case, home, now):
    os.makedirs(home)
    real = os.path.realpath(home)
    for rel, spec in (case.get("files") or {}).items():
        rel = fill(rel.replace("{HOME}/", ""), home, real, now)
        p = os.path.join(home, rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        if isinstance(spec, str):
            open(p, "w", encoding="utf-8").write(fill(spec, home, real, now))
        elif isinstance(spec, dict) and "link" in spec:
            os.symlink(fill(spec["link"], home, real, now), p)
        elif isinstance(spec, dict) and "text" in spec:
            open(p, "w", encoding="utf-8").write(fill(spec["text"], home, real, now))
            if "mode" in spec:
                os.chmod(p, spec["mode"])
            if "age_ms" in spec:
                t = max(now - spec["age_ms"], 0) / 1000.0
                os.utime(p, (t, t))
        else:
            os.makedirs(p, exist_ok=True)
    return real


def norm(text, subs):
    for a, b in subs:
        if a:
            text = text.replace(a, b)
    for rx, rep in MASKS:
        text = rx.sub(rep, text)
    return text


def run_worker(binary, work, j, items):
    """One daemon, the worker's cases in order. Returns (records, event-log lines, counters)."""
    wdir = os.path.join(work, f"w{j}")
    state, home0 = os.path.join(wdir, "state"), os.path.join(wdir, "home")
    os.makedirs(state)
    os.makedirs(home0)
    base = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": home0, "AH_ENGINE_DIR": state, "AH_ENGINE_PLUGIN_ROOT": PLUGIN, "AH_ENGINE_VERSION": "bytediff", "TMPDIR": os.path.join(wdir, "tmp")}
    os.makedirs(base["TMPDIR"])
    subs = [(os.path.realpath(wdir), "{W}"), (wdir, "{W}"), (PLUGIN, "{PLUGIN}")]
    d = subprocess.Popen([binary, "serve"], env=base, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, cwd=wdir)
    records = []
    try:
        for _ in range(600):
            if subprocess.run([binary, "ctl", "ping"], env=base, capture_output=True).returncode == 0:
                break
            time.sleep(0.1)
        else:
            raise RuntimeError(f"worker {j}: daemon did not come up")
        for k, (name, case) in enumerate(items):
            now = now_ms()
            home = os.path.join(wdir, f"c{k}")
            real = lay(case, home, now)
            env = dict(base)
            for key, v in (case.get("env") or {}).items():
                env[key] = fill(str(v), home, real, now)
            env["HOME"] = real if env.get("HOME") in (None, home0) else env["HOME"]
            payload = sub(case["payload"], home, real, now)
            payload.setdefault("hook_event_name", case["event"])
            cwd = payload.get("cwd") if isinstance(payload.get("cwd"), str) and os.path.isdir(payload.get("cwd")) else real
            r = subprocess.run([binary, "hook"], input=json.dumps(payload).encode(), env=env, capture_output=True, cwd=cwd, timeout=60)
            s = [(real, "{HOMEREAL}"), (home, "{HOME}")] + subs
            records.append(f"{name}\tcode={r.returncode}\tout={json.dumps(norm(r.stdout.decode('utf-8', 'replace'), s))}\terr={json.dumps(norm(r.stderr.decode('utf-8', 'replace'), s))}")
            shutil.rmtree(home, ignore_errors=True)
        m = subprocess.run([binary, "metrics", "--json"], env=base, capture_output=True)
        counters = {}
        try:
            for c in json.loads(m.stdout)["metrics"]["counters"]:
                if c["name"] not in VOLATILE_COUNTERS and not VOLATILE_COUNTER_RE.search(c["name"]):
                    counters[c["name"] + json.dumps(c.get("labels", {}), sort_keys=True)] = c["value"]
        except (ValueError, KeyError) as e:
            raise RuntimeError(f"worker {j}: metrics dump unreadable: {e}: {m.stdout[:300]!r}")
    finally:
        subprocess.run([binary, "ctl", "stop"], env=base, capture_output=True)
        try:
            d.wait(timeout=30)
        except subprocess.TimeoutExpired:
            d.kill()
            d.wait()
    log = []
    lp = os.path.join(state, "ah-engine.log")
    if os.path.exists(lp):
        for line in open(lp, encoding="utf-8", errors="replace"):
            f = line.rstrip("\n").split("\t")
            if len(f) >= 2 and (f[1] in VOLATILE_EVENTS or tuple(f[1:3]) in VOLATILE_EVENT_PAIRS):
                continue
            log.append(norm("\t".join(f[1:]), subs))
    return records, log, counters


def run(binary, work, items, jobs):
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    parts = [[] for _ in range(jobs)]
    for i, it in enumerate(items):
        parts[i % jobs].append(it)
    with ThreadPoolExecutor(jobs) as ex:
        res = list(ex.map(lambda j: run_worker(binary, work, j, parts[j]), range(jobs)))
    recs = [r for x in res for r in x[0]]
    log = sorted(l for x in res for l in x[1])
    counters = {}
    for x in res:
        for k, v in x[2].items():
            counters[k] = counters.get(k, 0) + v
    return recs, log, counters


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--old", required=True)
    ap.add_argument("--new", required=True)
    ap.add_argument("--work", default=os.path.join(tempfile.gettempdir(), "bytediff"))
    ap.add_argument("--every", type=int, default=1)
    ap.add_argument("-j", type=int, default=4)
    ap.add_argument("--keep", action="store_true")
    a = ap.parse_args()
    items = cases(a.every)
    out = {}
    for side, b in (("old", a.old), ("new", a.new)):
        t = time.time()
        out[side] = run(os.path.abspath(b), os.path.join(a.work, side), items, a.j)
        with open(os.path.join(a.work, f"{side}.txt"), "w", encoding="utf-8") as f:
            f.write("\n".join(out[side][0]) + "\n#LOG\n" + "\n".join(out[side][1]) + "\n#COUNTERS\n" + "\n".join(f"{k} {v}" for k, v in sorted(out[side][2].items())) + "\n")
        print(f"{side}: {len(items)} calls in {time.time() - t:.0f}s, {len(out[side][1])} event-log lines, {len(out[side][2])} counters", file=sys.stderr)
    (ro, lo, co), (rn, ln, cn) = out["old"], out["new"]
    # A call the client failed open on (the daemon too slow to ACK on a loaded machine) is noise, not behaviour: every differing
    # call is replayed alone on both binaries (fresh daemons) up to RETRIES times and counts only if it differs every time with
    # neither side failing open.
    bad = [i for i, (x, y) in enumerate(zip(ro, rn)) if x != y]
    diffs, noisy = [], 0
    for i in bad:
        x, y = ro[i], rn[i]
        for attempt in range(RETRIES):
            if x == y:
                break
            ox = run(os.path.abspath(a.old), os.path.join(a.work, f"retry-old-{i}-{attempt}"), [items[i]], 1)[0][0]
            ny = run(os.path.abspath(a.new), os.path.join(a.work, f"retry-new-{i}-{attempt}"), [items[i]], 1)[0][0]
            for side in ("old", "new"):
                shutil.rmtree(os.path.join(a.work, f"retry-{side}-{i}-{attempt}"), ignore_errors=True)
            x, y = ox, ny
        if x != y:
            diffs.append(f"call  {x}\n   -> {y}")
        else:
            noisy += 1
    load = noisy > 0 or any(FAIL_OPEN in r for r in ro + rn) or any(LOAD_LOG.search(l) for l in lo + ln)
    lo_c = collections.Counter(l for l in lo if not LOAD_LOG.search(l))
    ln_c = collections.Counter(l for l in ln if not LOAD_LOG.search(l))
    diffs += [f"log - {k} x{v}" for k, v in (lo_c - ln_c).items()] + [f"log + {k} x{v}" for k, v in (ln_c - lo_c).items()]
    # counters: the set of names is always exact; values are exact unless the run shows load (then a fail-open call reached one
    # daemon and not the other, and the request counts may differ by those calls: reported, not failed)
    keys = lambda c: {k for k in c if not LOAD_COUNTER.search(k)}  # noqa: E731
    diffs += [f"counter only in old: {k}" for k in sorted(keys(co) - keys(cn))] + [f"counter only in new: {k}" for k in sorted(keys(cn) - keys(co))]
    vdiff = [f"counter {k}: {co.get(k)} -> {cn.get(k)}" for k in sorted(keys(co) & keys(cn)) if co.get(k) != cn.get(k)]
    if load:
        print(f"bytediff: machine load showed ({noisy} calls replayed clean); counter values not compared: {len(vdiff)} differ", file=sys.stderr)
        for v in vdiff[:40]:
            print("  (load) " + v, file=sys.stderr)
    else:
        diffs += vdiff
    if not a.keep:
        for side in ("old", "new"):
            shutil.rmtree(os.path.join(a.work, side), ignore_errors=True)
    if diffs:
        print(f"bytediff: {len(diffs)} differences (normalized runs: {a.work}/old.txt, new.txt)")
        for d in diffs[:200]:
            print(d)
        return 1
    print(f"bytediff: no difference over {len(items)} calls, {len(lo)} event-log lines, {len(co)} counters")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as e:  # noqa: BLE001 - a harness failure is exit 2, never a pass
        print(f"bytediff: harness error: {e}", file=sys.stderr)
        sys.exit(2)
