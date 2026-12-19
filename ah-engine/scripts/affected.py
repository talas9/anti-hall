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

    try:
        ancestor = git("merge-base", "HEAD", base).strip().decode()
    except subprocess.CalledProcessError:
        return set(), "no merge base with " + base
    # Keep both sides of a rename and the staged version even if a worktree
    # edit cancels it. Path names are data, never shell or nextest syntax.
    paths = set()
    for args in (["diff", "--cached", "--no-renames", "--name-only", "-z", ancestor, "--"],
                 ["diff", "--no-renames", "--name-only", "-z", "--"],
                 ["ls-files", "--others", "--exclude-standard", "-z", "--"]):
        paths.update(os.fsdecode(p) for p in git(*args).split(b"\0") if p)
    return paths, "empty change set" if not paths else ""


def scope(paths, metadata):
    root = Path(metadata["workspace_root"])
    packages = {p["name"]: p for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}
    owners = {Path(p["manifest_path"]).parent.relative_to(root).as_posix(): name
              for name, p in packages.items()}
    affected, modules = set(), set()
    for path in sorted(paths):
        file = Path("..") / path
        if not file.is_file() or file.is_symlink():
            return [], [], "deleted or indirect path " + repr(path)
        it = re.fullmatch(r"ah-engine/tests/it/([a-zA-Z_][a-zA-Z_0-9]*)\.rs", path)
        if it and f"mod {it[1]};" in Path("tests/it/main.rs").read_text().splitlines():
            modules.add(it[1])
            continue
        member = re.fullmatch(r"ah-engine/(crates/[^/]+)/src/.+\.rs", path)
        if not member or member[1] not in owners:
            return [], [], "shared or unknown input " + repr(path)
        affected.add(owners[member[1]])
    # Include build, development and optional consumers too. Never assume
    # a package is a leaf because no current feature enables its caller.
    while True:
        callers = {name for name, p in packages.items()
                   if any(d["name"] in affected for d in p["dependencies"])}
        if callers <= affected:
            break
        affected.update(callers)
    return sorted(affected), sorted(modules), ""


def main():
    paths, reason = changed(os.environ.get("AH_DEV_BASE", "origin/dev"))
    packages, modules = [], []
    if not reason:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
        packages, modules, reason = scope(paths, metadata)
    print(f"Changed paths ({len(paths)}): {sorted(paths)!r}", file=sys.stderr)
    print("Scope:", reason or f"members and consumers {packages}, integration modules {modules}",
          "+ policy", file=sys.stderr)
    # Each selector is checked separately so policy cannot mask an empty pack.
    commands = []
    if reason:
        commands.append(["--workspace", "--profile", "quick"])
    for package in packages:
        commands.append(["-p", package, "--profile", "quick"])
    for module in modules:
        commands.append(["-p", "ah-engine", "--test", "it", "--ignore-default-filter",
                         "-E", f"test(/^{module}::/)"])
    commands.append(["-p", "ah-engine", "--test", "it", "--test", "no_node", "--profile", "policy"])
    result = 0
    for args in commands:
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
