"""Selection regressions using a private Git index, real metadata and no builds."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import affected


class Selection(unittest.TestCase):
    def setUp(self):
        original = Path.cwd()
        self.meta = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"]))
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.addCleanup(os.chdir, original)
        self.root = Path(temp.name)
        os.chdir(self.root)
        self.git("init", "-q")
        self.leaf = "ah-engine/crates/ah-ops/src/operator/routine.rs"
        self.shared = "ah-engine/crates/ah-core/src/health.rs"
        self.it = "ah-engine/tests/it/reliability.rs"
        for name in [self.leaf, self.shared, self.it]:
            self.write(name)
        self.write(self.it, "#[test]\nfn initial() {}")
        self.write("ah-engine/tests/it/main.rs", "mod task_window;\nmod reliability;\nmod fake_orca_runtime;\n")
        self.git("add", ".")
        self.git("-c", "user.name=fixture", "-c", "user.email=test@example.org",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
        os.chdir("ah-engine")

    def git(self, *args):
        subprocess.run(["git", "-C", self.root, *args], check=True)

    def write(self, name, body="initial"):
        path = self.root / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_text(body)

    def select(self):
        paths, error = affected.changed("HEAD")
        self.assertFalse(error)
        return affected.scope(paths, self.meta)

    def test_reverse_dependencies_and_staged_reversal(self):
        self.write(self.leaf, "staged")
        self.git("add", self.leaf)
        self.write(self.leaf)
        packages, modules, why = self.select()
        self.assertEqual(packages, ["ah-daemon", "ah-engine", "ah-ops"])
        self.assertFalse(modules or why)
        self.write(self.shared, "unstaged")
        self.assertIn("ah-store", self.select()[0])

    def test_modules_deletion_and_rename(self):
        self.write(self.it, "#[test]\nfn unstaged() {}")
        self.write("ah-engine/tests/it/task_window.rs", "#[test]\nfn added() {}")
        self.assertEqual(self.select(), ([], ["reliability", "task_window"], ""))
        self.git("mv", self.leaf, self.leaf + ".rs")
        self.assertIn("deleted", self.select()[2])

    def test_broad_changes_preserve_excluded_modules(self):
        self.write(self.it, "#[test]\nfn changed() {}")
        self.write("ah-engine/tests/it/fake_orca_runtime.rs", "pub fn shared() {}")
        packages, modules, reason = self.select()
        self.assertIn("fake_orca_runtime", reason)
        self.assertEqual(modules, ["reliability"])
        module, quick, policy = affected.packs(packages, modules, reason)
        self.assertIn("--ignore-default-filter", module)
        self.assertIn("test(/^reliability::/)", module)
        self.assertIn("quick", quick)
        self.assertEqual(policy[:3], ["--workspace", "--profile", "policy"])
        self.assertIn("reliability", policy[-1])
        self.assertIn(self.it, affected.changed("missing")[0])

    def test_exported_helper_also_with_direct_tests(self):
        self.write(self.it, "pub(crate) fn fixture() {}\n#[test]\nfn direct() {}")
        self.write("ah-engine/tests/it/task_window.rs",
                   "use super::reliability::fixture;\n#[test]\nfn consumer() { fixture() }")
        self.git("add", "ah-engine/tests/it/task_window.rs")
        self.git("-c", "user.name=fixture", "-c", "user.email=test@example.org",
                 "-c", "commit.gpgsign=false", "commit", "-qm", "consumer")
        packages, modules, reason = self.select()
        self.assertEqual(modules, ["reliability"])
        self.assertIn("shared integration fixture", reason)
        self.assertIn("--workspace", affected.packs(packages, modules, reason)[1])

    def test_policy_uses_its_own_profile_once(self):
        expr = "test(/^reference::/) | binary(no_node)"
        quick, policy = affected.packs([], [], "shared", expr)
        self.assertIn(expr, quick[-1])
        self.assertEqual(policy, ["--workspace", "--profile", "policy"])
        module, engine, leaf, policy = affected.packs(["ah-engine", "ah-ops"], ["reference"], "", expr)
        self.assertIn("--ignore-default-filter", module)
        self.assertIn("(binary(=it) | binary(=no_node))", engine[-1])
        self.assertIn(expr, engine[-1])
        self.assertNotIn("-E", leaf)
        self.assertIn("reference", policy[-1])
        self.assertEqual(affected.packs([], [], "shared")[0], ["--workspace", "--profile", "quick"])

    def test_launcher_failure_does_not_hide_engine_results(self):
        # Empty diff takes the workspace fallback without Cargo metadata.
        with patch.object(affected, "changed", return_value=(set(), "empty change set")), \
             patch.object(affected, "policy_filter", return_value=""), \
             patch.object(affected.subprocess, "run") as run:
            run.side_effect = [subprocess.CompletedProcess([], rc) for rc in (101, 100, 0)]
            with self.assertRaises(SystemExit) as raised:
                affected.main()
            self.assertEqual(raised.exception.code, 101)
            launcher, quick, policy = [c.args[0] for c in run.call_args_list]
            self.assertEqual(launcher, ["../ah-launcher/test.sh"])
            self.assertIn("quick", quick)
            self.assertIn("policy", policy)

    def test_launcher_is_required_even_with_other_edits(self):
        for path in ("ah-launcher/Cargo.lock", "ah-launcher/src/gate.rs", "ah-engine/crates/ah-installrec/src/lib.rs"):
            self.assertTrue(affected.needs_launcher({path, self.it}, ""))
        self.assertTrue(affected.needs_launcher(set(), "no merge base"))
        self.assertFalse(affected.needs_launcher({self.leaf}, ""))

    def test_unknown_and_shared_inputs(self):
        self.assertIn("empty", affected.changed("HEAD")[1])
        self.assertIn("merge base", affected.changed("missing")[1])
        for path in ("dev", "ah-engine/tests/it/shared.rs", "plugins/anti-hall/engine/defaults/dispatch.toml",
                     "ah-engine/scripts/affected.py", "ah-engine/Cargo.toml",
                     "ah-engine/crates/ah-ops/build.rs", "ah-engine/tests/it/main.rs",
                     "ah-engine/tests/it/foo bar\n.rs", "ah-engine/.config/nextest.toml"):
            self.write(path)
            reason = affected.scope({path}, self.meta)[2]
            self.assertIn("unknown", reason)
            self.assertTrue(affected.needs_launcher({path}, reason))


if __name__ == "__main__":
    unittest.main()
