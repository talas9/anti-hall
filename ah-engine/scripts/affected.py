"""Local verification scope. Called by ./dev from the Cargo workspace."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys


def changed(base):
    def git(*args):
        return subprocess.check_output(["git", "-C", "..", *args])

    reason = ""
    try:
        revision = [git("merge-base", "HEAD", base).strip().decode()]
    except subprocess.CalledProcessError:
        revision = []
        reason = "no merge base with " + base
    # Keep both sides of a rename and the staged version even if a worktree
    # edit cancels it. Path names are data, never shell or nextest syntax.
    paths = set()
    for args in (["diff", "--cached", "--no-renames", "--name-only", "-z", *revision, "--"],
                 ["diff", "--no-renames", "--name-only", "-z", "--"],
                 ["ls-files", "--others", "--exclude-standard", "-z", "--"]):
        paths.update(os.fsdecode(p) for p in git(*args).split(b"\0") if p)
    return paths, reason or ("empty change set" if not paths else "")


def scope(paths, metadata):
    root = Path(metadata["workspace_root"])
    packages = {p["name"]: p for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}
    owners = {Path(p["manifest_path"]).parent.relative_to(root).as_posix(): name
              for name, p in packages.items()}
    affected, modules = set(), set()
    reason = ""
    registry = Path("tests/it/main.rs")
    declarations = registry.read_text().splitlines() if registry.is_file() else []
    for path in sorted(paths):
        file = Path("..") / path
        if not file.is_file() or file.is_symlink():
            reason = reason or "deleted or indirect path " + repr(path)
            continue
        it = re.fullmatch(r"ah-engine/tests/it/([a-zA-Z_][a-zA-Z_0-9]*)\.rs", path)
        if it and f"mod {it[1]};" in declarations:
            source = file.read_text(errors="replace")
            direct = re.search(r"(?m)^\s*#\[test\]", source)
            if direct:
                modules.add(it[1])
            # A test module can also supply fixtures to its siblings.
            # Prefer a false positive over guessing at Rust import paths.
            if not direct or re.search(r"\b(pub|macro_export)\b", source):
                reason = reason or "shared integration fixture " + repr(path)
            continue
        member = re.fullmatch(r"ah-engine/(crates/[^/]+)/src/.+\.rs", path)
        if not member or member[1] not in owners:
            reason = reason or "shared or unknown input " + repr(path)
            continue
        affected.add(owners[member[1]])
    if reason:
        # A broad edit must not drop an explicitly changed module that
        # quick normally excludes (for example reliability).
        return [], sorted(modules), reason
    # Include build, development and optional consumers too. Never assume
    # a package is a leaf because no current feature enables its caller.
    while True:
        callers = {name for name, p in packages.items()
                   if any(d["name"] in affected for d in p["dependencies"])}
        if callers <= affected:
            break
        affected.update(callers)
    return sorted(affected), sorted(modules), ""


def policy_filter():
    # Python 3.9/3.10 still run both packs in full. Never copy the policy
    # selector here or infer coverage from a module name.
    try:
        import tomllib
    except ImportError:
        return ""
    with open(".config/nextest.toml", "rb") as config:
        return tomllib.load(config)["profile"]["policy"]["default-filter"].strip()


def packs(packages, modules, reason, policy_expr=""):
    # Preserve a nonempty selection per module and package. Cargo can unify
    # test-hooks differently if consumers are combined in one invocation.
    commands = []
    engine = ["--workspace"] if reason else ["-p", "ah-engine"]
    for module in modules:
        commands.append([*engine, "--test", "it", "--ignore-default-filter",
                         "-E", f"test(/^{module}::/)"])
    covered = [f"(binary(=it) & test(/^({'|'.join(modules)})::/))"] if modules else []
    policy = engine if reason else [*engine, "--test", "it", "--test", "no_node"]
    # A narrow policy pass covers only these two binaries. Exclude cases
    # from quick only where the following pass will actually execute them.
    skip = covered.copy()
    if policy_expr:
        targets = "" if reason else "(binary(=it) | binary(=no_node)) & "
        skip.append(f"({targets}({policy_expr}))")
    omit = ["-E", "not (" + " | ".join(skip) + ")"] if skip else []
    if reason:
        commands.append(["--workspace", "--profile", "quick", *omit])
    for package in packages:
        commands.append(["-p", package, "--profile", "quick", *(omit if package == "ah-engine" else [])])
    policy_omit = ["-E", "not " + covered[0]] if covered else []
    return [*commands, [*policy, "--profile", "policy", *policy_omit]]


def needs_launcher(paths, reason):
    # Outside the workspace. Include shared path dependencies and uncertain bases.
    prefixes = ("ah-launcher/", "ah-engine/crates/ah-shellwords/", "ah-engine/crates/ah-loadscale/",
                "ah-engine/crates/ah-installrec/", "ah-engine/crates/ah-core/")
    return bool(reason) or any(path.startswith(prefixes) for path in paths)


def main():
    paths, reason = changed(os.environ.get("AH_DEV_BASE", "origin/dev"))
    packages, modules = [], []
    if paths:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
        packages, modules, fallback = scope(paths, metadata)
        reason = reason or fallback
        if reason:
            packages = []
    result = 0
    if needs_launcher(paths, reason):
        print("Testing ah-launcher", file=sys.stderr)
        result = subprocess.run(["../ah-launcher/test.sh"]).returncode
    print(f"Changed paths ({len(paths)}): {sorted(paths)!r}", file=sys.stderr)
    print("Scope:", reason or f"members and consumers {packages}",
          f"+ integration modules {modules} + policy", file=sys.stderr)
    for args in packs(packages, modules, reason, policy_filter()):
        print("nextest:", *args, file=sys.stderr)
        command = ["cargo", "nextest", "run", "--locked", "--no-tests=fail",
                   "--no-fail-fast", "--retries", "0", "--cargo-profile", "test-fast", "-j", os.getenv("NEXTEST_TEST_THREADS") or "2", *args]
        status = subprocess.run(command).returncode
        if status and result in (0, 4):
            result = status
        if status not in (0, 4, 100):
            break  # a broken build cannot provide further test evidence
    sys.exit(result)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode or 1)
