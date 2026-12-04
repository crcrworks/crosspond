"""scripts/ci/test-zgx.sh ui: flaky, pre-existing and new Luau UI failures."""

import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


FAKE_ZGX = """#!/bin/sh
filter="${3:-}"
case "$filter" in
  "")
    echo "ok   healthy test (1 ms)"
    echo "FAIL flaky full-run failure (ui/tests/x.test.luau)"
    echo "FAIL new branch failure (ui/tests/x.test.luau)"
    echo "FAIL old baseline failure (ui/tests/x.test.luau)"
    echo "1 passed, 3 failed"
    exit 1
    ;;
  "flaky full-run failure")
    echo "ok   flaky full-run failure (1 ms)"
    exit 0
    ;;
  "new branch failure")
    case "$PWD" in
      */zgx-baseline.*)
        echo "ok   new branch failure (1 ms)"
        exit 0
        ;;
      *)
        echo "FAIL new branch failure (ui/tests/x.test.luau)"
        exit 1
        ;;
    esac
    ;;
  "old baseline failure")
    echo "FAIL old baseline failure (ui/tests/x.test.luau)"
    exit 1
    ;;
esac
echo "0 passed, 0 failed"
"""


class ZgxUiTests(unittest.TestCase):
    def test_ui_triage_separates_flake_baseline_and_new_failures(self):
        with tempfile.TemporaryDirectory() as root:
            repo = pathlib.Path(root)
            script = repo / "scripts" / "ci" / "test-zgx.sh"
            script.parent.mkdir(parents=True)
            shutil.copy2(ROOT / "scripts" / "ci" / "test-zgx.sh", script)
            shutil.copy2(ROOT / "scripts" / "ci" / "zgx-known-failures.txt",
                         repo / "scripts" / "ci" / "zgx-known-failures.txt")
            (repo / "apps" / "zgx").mkdir(parents=True)
            (repo / "apps" / "zgx" / ".keep").write_text("")
            (repo / "apps" / "zgx" / "Cargo.toml").write_text(
                'zgx = { git = "https://github.com/zeronsh/zgx", rev = "0123456789abcdef" }\n')
            zgx = repo / "zgx-fake"
            zgx.write_text(FAKE_ZGX)
            zgx.chmod(0o755)

            env = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                   "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
            def git(*args):
                return subprocess.run(["git", "-C", root, *args], check=True, capture_output=True,
                                      text=True, env=env).stdout.strip()

            git("init", "-q")
            git("add", "-A")
            git("commit", "-q", "-m", "base")
            base = git("rev-parse", "HEAD")
            (repo / "branch-change").write_text("x")
            git("add", "-A")
            git("commit", "-q", "-m", "branch")

            run = subprocess.run([str(script), "ui", str(zgx)], capture_output=True, text=True,
                                 env={**env, "ZGX_BASELINE_REF": base})
            self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
            self.assertIn("flaky full-run failure", run.stdout)
            self.assertIn("passed when run alone", run.stdout)
            self.assertIn("old baseline failure", run.stdout)
            self.assertIn("also present at baseline", run.stdout)
            self.assertIn("aren't known or baseline failures", run.stdout)
            self.assertIn("new branch failure", run.stdout)

            strict = subprocess.run([str(script), "ui", str(zgx)], capture_output=True, text=True, env=env)
            self.assertEqual(strict.returncode, 1, strict.stdout + strict.stderr)
            self.assertIn("old baseline failure", strict.stdout)
            self.assertNotIn("also present at baseline", strict.stdout)


if __name__ == "__main__":
    unittest.main()
