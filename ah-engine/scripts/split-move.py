#!/usr/bin/env python3
"""#848 steps 14-26: move one layer (or all) of ah-engine/src into its workspace crate, mechanically.

NOT RUN YET. Dry run by default (prints every action); --apply performs them. Run from ah-engine/.

    python3 -I scripts/split-move.py --layer core            # one extraction step (recommended: one layer per PR)
    python3 -I scripts/split-move.py --layer ipc --layer jev # two independent layers in one step
    python3 -I scripts/split-move.py --all --skip-preflight  # dry-run inspection of every layer (refused with --apply)

Preconditions (checked): step 12 and step 13 are done, i.e.
  - tests/layering_baseline.txt has no `edge` line and tests/crate_layers.toml [moves] is empty (every item move is physical);
  - Cargo.toml has a [workspace] table with [workspace.package] and [workspace.dependencies] (step 13);
  - the git tree is clean;
  - every layer below the requested ones is already moved (a moved layer may only depend on moved layers).

What it does per moved layer L (crate C = CRATE[L]):
  1. `git mv src/<p>.rs|src/<p>/ -> crates/C/src/...` for every module path p whose longest crate_layers.toml prefix is in L
     (same relative path, so `include_str!` / `#[path]` siblings inside src keep working).
  2. Partial modules (a parent module owned by another layer, e.g. `checks` vs `checks/guardkit`):
     - in C, a stub `<parent>/mod.rs` with `pub mod <child>;` for C's children, plus `pub use <lower>::<parent>::*;` when the
       parent itself lives in a lower crate (explicit children shadow the glob);
     - in the parent's file (root package or a higher crate later), `mod <child>;` becomes `pub use C::<parent>::<child>;`.
  3. crates/C/src/lib.rs: the root crate attributes, `pub use <each lower crate>::*;` (so every `crate::<mod>` path of the
     moved code still resolves: no `use` rewrite is needed for downward refs), and `pub mod <top>;` per owned/stub module.
  4. crates/C/Cargo.toml: workspace package/lints, path deps on every lower crate, and every root [dependencies] entry as
     `{ workspace = true }` (the fix chunk prunes unused ones; dep_budget catches growth).
  5. Root package: src/lib.rs `pub mod <top>;` lines of moved modules are removed and `pub use C::*;` added; Cargo.toml gets
     `C = { path = "crates/C" }` under [dependencies].
  6. Report (stdout): files that reach outside src (`include_str!("../..`, `#[path = "../`), `super::` chains that cross the
     new crate edge, and the `pub(crate)` count of the moved files: the per-crate fix chunk's starting list.
It never deletes a file and never touches git history beyond `git mv` / `git add`.
"""
import argparse, os, re, subprocess, sys, tomllib
from pathlib import Path

# Layer -> crate. `host` is the design's ah-checks. loadscale is carved out of core into the L0 crate shared with ah-launcher.
CRATE = {"shellwords": "ah-shellwords", "loadscale": "ah-loadscale", "core": "ah-core", "store": "ah-store", "scan": "ah-scan",
         "ipc": "ah-ipc", "jev": "ah-jev", "mesh": "ah-mesh", "tasks": "ah-tasks", "script": "ah-script", "agents": "ah-agents",
         "host": "ah-checks", "ops": "ah-ops", "daemon": "ah-daemon"}
SPLIT_OUT = {"loadscale": "loadscale"}  # module prefix -> its own L0 layer, ahead of core


def ident(crate): return crate.replace("-", "_")


def sh(cmd, apply):
    print("+ " + " ".join(cmd))
    if apply: subprocess.run(cmd, check=True)


def load_layers(root):
    t = tomllib.loads((root / "tests/crate_layers.toml").read_text())
    order = list(t["order"])
    order.insert(order.index("core"), "loadscale")
    prefixes = {}
    for layer, ps in t["layers"].items():
        for p in ps:
            prefixes[p] = SPLIT_OUT.get(p, layer)
    return order, prefixes, t


def layer_of(mod, prefixes):
    best = None
    for p, layer in prefixes.items():
        if mod == p or mod.startswith(p + "/"):
            if best is None or len(p) > len(best[0]): best = (p, layer)
    return best[1] if best else None


def modules(src):
    """module path (src-relative, no .rs, `x/mod.rs` -> `x`) -> file path, for every module file except roots and bins."""
    out = {}
    for f in sorted(src.rglob("*.rs")):
        rel = f.relative_to(src).as_posix()
        if rel in ("lib.rs", "main.rs") or rel.startswith("bin/"): continue
        mod = rel[:-3]
        if mod.endswith("/mod"): mod = mod[:-4]
        out[mod] = f
    return out


def preflight(root, t, order, targets, done):
    errs = []
    base = (root / "tests/layering_baseline.txt").read_text()
    if any(l.startswith("edge ") for l in base.splitlines()): errs.append("layering_baseline.txt still has edge lines (step 12 open)")
    if any(t.get("moves", {}).values()): errs.append("crate_layers.toml [moves] is not empty (item moves are not physical yet)")
    cargo = (root / "Cargo.toml").read_text()
    for need in ("[workspace.package]", "[workspace.dependencies]"):
        if need not in cargo: errs.append(f"Cargo.toml has no {need} (step 13 open)")
    if subprocess.run(["git", "status", "--porcelain"], capture_output=True, text=True, cwd=root).stdout.strip():
        errs.append("git tree is not clean")
    for L in targets:
        for lower in order[:order.index(L)]:
            if lower not in done and lower not in targets: errs.append(f"layer {L}: lower layer {lower} is not moved yet")
    return errs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--layer", action="append", default=[])
    ap.add_argument("--all", action="store_true")
    ap.add_argument("--apply", action="store_true")
    ap.add_argument("--skip-preflight", action="store_true", help="dry-run inspection only; refused with --apply")
    a = ap.parse_args()
    root = Path.cwd()
    if not (root / "tests/crate_layers.toml").exists(): sys.exit("run from ah-engine/")
    order, prefixes, t = load_layers(root)
    done = {L for L in order if (root / "crates" / CRATE[L] / "Cargo.toml").exists()}
    targets = [L for L in order if (a.all and L not in done) or L in a.layer]
    if not targets: sys.exit("nothing to move (name --layer <l> or --all)")
    if a.all and a.apply: sys.exit("--all is a dry-run inspection only; apply one layer per step (--layer)")
    errs = preflight(root, t, order, targets, done)
    if errs and (a.apply or not a.skip_preflight):
        sys.exit("preflight failed:\n  " + "\n  ".join(errs))
    src = root / "src"
    mods = modules(src)
    # `#[path = "..."]` targets (test files such as daemon_overload/tests.rs) follow the file that names them
    referrer = {}
    for m, f in mods.items():
        for p in re.findall(r'#\[path\s*=\s*"([^"]+)"\]', f.read_text()):
            tgt = (f.parent / p).resolve()
            for m2, f2 in mods.items():
                if f2.resolve() == tgt: referrer[m2] = m
    owner = {}
    for m in mods:
        L = layer_of(m, prefixes)
        seen = set()
        r = m
        while L is None and r in referrer and r not in seen:
            seen.add(r); r = referrer[r]; L = layer_of(r, prefixes)
        if L is None: sys.exit(f"module {m} has no layer in crate_layers.toml and no #[path] referrer with one")
        owner[m] = L
    rank = {L: i for i, L in enumerate(order)}
    root_lib = (src / "lib.rs").read_text()
    attrs = [l for l in root_lib.splitlines() if l.startswith("#![")]
    report = []
    # Stub parents of every layer, computed up front: a module name P can be held (owned or stubbed) by several crates.
    stubs_of = {}
    for m, L in owner.items():
        if m in referrer: continue  # a #[path] file is reached through its referrer, not the directory tree
        parts = m.split("/")
        for i in range(1, len(parts)):
            parent, child = "/".join(parts[:i]), parts[i]
            if owner.get(parent) != L: stubs_of.setdefault(L, {}).setdefault(parent, set()).add(child)

    def holders(P):
        return [L for L in order if owner.get(P) == L or P in stubs_of.get(L, {})]

    def nearest_lower(P, L):
        lo = [h for h in holders(P) if rank[h] < rank[L]]
        return lo[-1] if lo else None

    def disambiguate(layers, own_tops):
        """`pub use <highest>::T;` for each top name T that 2+ of `layers` export and this crate does not define itself
        (otherwise two glob re-exports make T ambiguous)."""
        out = []
        for T in sorted({t.split("/")[0] for t in list(owner) if "/" not in t} | {p for L in layers for p in stubs_of.get(L, {}) if "/" not in p}):
            hs = [h for h in holders(T) if h in layers]
            if len(hs) >= 2 and T not in own_tops: out.append(f"pub use {ident(CRATE[hs[-1]])}::{T};")
        return out

    for L in targets:
        C = CRATE[L]; cdir = root / "crates" / C; csrc = cdir / "src"
        mine = sorted(m for m, ol in owner.items() if ol == L)
        print(f"\n== layer {L} -> crates/{C}: {len(mine)} module files")
        # 1. git mv each file (files, not dirs: a dir can hold modules of several layers)
        for m in mine:
            f = mods[m]; dst = csrc / f.relative_to(src)
            if a.apply: dst.parent.mkdir(parents=True, exist_ok=True)
            sh(["git", "mv", str(f.relative_to(root)), str(dst.relative_to(root))], a.apply)
        # 2. partial parents: every ancestor of a moved module that is not itself moved here
        stubs = stubs_of.get(L, {})
        tops = sorted({m.split("/")[0] for m in mine})
        for parent, children in sorted(stubs.items()):
            po = owner.get(parent)
            lines = [f"//! Part of `{parent}` that lives in {C} (#848 split; the rest is in {CRATE[po] if po else 'the facade'})."]
            lo = nearest_lower(parent, L)  # chain to the nearest lower crate holding `parent` (owner or stub)
            if lo: lines.append(f"pub use {ident(CRATE[lo])}::{parent.replace('/', '::')}::*;")
            lines += [f"pub mod {c};" for c in sorted(children) if (parent + "/" + c) in mine or (parent + "/" + c) in stubs]
            stub = csrc / parent / "mod.rs"
            print(f"stub {stub.relative_to(root)}: {lines[1:]}")
            if a.apply: stub.parent.mkdir(parents=True, exist_ok=True); stub.write_text("\n".join(lines) + "\n")
            # the parent's own file (still in src/ or a higher crate): `mod child;` -> `pub use C::parent::child;`
            # A parent in a LOWER crate (script/mod.rs vs script/host_*) just drops `mod child;`: the stub above re-exports it
            # and adds the child, and a lower crate may not name a higher one.
            if parent in mods and owner[parent] != L:
                pf = mods[parent]
                if not pf.exists() and owner[parent] in done:  # already moved by an earlier step
                    pf = root / "crates" / CRATE[owner[parent]] / "src" / pf.relative_to(src)
                txt = pf.read_text() if pf.exists() else ""
                lower_parent = rank[owner[parent]] < rank[L]
                for c in sorted(children):
                    pat = re.compile(rf"^(\s*)(pub(\([^)]*\))?\s+)?mod\s+{re.escape(c)}\s*;\n?", re.M)
                    rep = "" if lower_parent else rf"\1pub use {ident(C)}::{parent.replace('/', '::')}::{c};" + "\n"
                    if pat.search(txt):
                        print(f"rewrite {pf.relative_to(root)}: mod {c}; -> " + ("(dropped: parent is lower)" if lower_parent else f"pub use {ident(C)}::...::{c};"))
                        txt = pat.sub(rep, txt)
                if a.apply and pf.exists(): pf.write_text(txt)
        # 3. lib.rs
        lowers = [CRATE[x] for x in order[:order.index(L)]]
        lib = [f"//! {C}: layer `{L}` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve."]
        lib += attrs + [f"pub use {ident(x)}::*;" for x in lowers] + disambiguate(order[:order.index(L)], set(tops))
        lib += [f"pub mod {m};" for m in tops]
        print(f"lib crates/{C}/src/lib.rs: {len(lowers)} re-exports, {[x for x in lib if x.startswith('pub use') and x.count('::') == 1 and not x.endswith('*;')]}, mods {tops}")
        if a.apply: (csrc / "lib.rs").write_text("\n".join(lib) + "\n")
        # 4. Cargo.toml
        deps = tomllib.loads((root / "Cargo.toml").read_text()).get("dependencies", {})
        man = [f'[package]\nname = "{C}"\nversion = "0.0.0"\npublish = false\nedition.workspace = true\nlicense.workspace = true\n',
               "[lints]\nworkspace = true\n", "[dependencies]"]
        man += [f'{x} = {{ path = "../{x}" }}' for x in lowers]
        man += [f"{d} = {{ workspace = true }}" for d in sorted(deps) if not d.startswith("ah-")]
        print(f"manifest crates/{C}/Cargo.toml: {len(lowers)} path deps, {len(man) - 3 - len(lowers)} workspace deps")
        if a.apply: (cdir / "Cargo.toml").write_text("\n".join(man) + "\n")
        # 5. root package
        for m in tops:
            if owner.get(m) == L or m not in owner:  # whole top module moved
                root_lib = re.sub(rf"^(\s*(#\[[^\]]*\]\s*)*)pub mod {re.escape(m)};\n", "", root_lib, flags=re.M)
        # a crate that holds only stub parents (shellwords: `dispatch`) is reached through the parent's `pub use`, not a glob
        if any(owner.get(m) == L for m in tops): root_lib = root_lib.rstrip("\n") + f"\npub use {ident(C)}::*;\n"
        cargo = (root / "Cargo.toml").read_text()
        cargo = cargo.replace("[dependencies]\n", f'[dependencies]\n{C} = {{ path = "crates/{C}" }}\n', 1)
        if a.apply: (root / "Cargo.toml").write_text(cargo)
        # 6. report
        for m in mine:
            f = mods[m]
            txt = f.read_text() if f.exists() else (csrc / f.relative_to(src)).read_text()
            for pat, what in ((r'include_(str|bytes)?!\("\.\./', "include reaches outside its dir"), (r'#\[path\s*=\s*"\.\./', "#[path] reaches up")):
                if re.search(pat, txt): report.append(f"{C} {m}: {what}")
            if re.search(r"\bsuper::super::", txt): report.append(f"{C} {m}: super::super:: chain, check the crate edge")
            n = len(re.findall(r"pub\(crate\)", txt))
            if n: report.append(f"{C} {m}: pub(crate) x{n}")
    # facade: names exported by 2+ moved crates that src/ no longer defines itself
    moved = [L for L in order if L in done or L in targets]
    in_src = {m for m, L in owner.items() if "/" not in m and L not in moved}
    for line in disambiguate(moved, in_src):
        if line not in root_lib: root_lib = root_lib.rstrip("\n") + "\n" + line + "\n"; print(f"facade: {line}")
    if a.apply: (src / "lib.rs").write_text(root_lib)
    print("\n== report (the fix chunk's starting list)")
    for r in report: print("  " + r)
    print("\nnext: build.rs keyscan must scan crates/*/src (design 2.4.1); cargo-q.sh check --workspace --tests; the 5 gate.")


if __name__ == "__main__":
    main()
