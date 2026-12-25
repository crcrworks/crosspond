"""scripts/ci/land.py: the local ff-only merge queue for PR-less main integration."""

import fcntl
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "ci"))

import land  # noqa: E402


def git(cwd, *args):
    result = subprocess.run(["git", "-C", str(cwd), *args], text=True, capture_output=True, check=False,
                            env={**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
                                 "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"})
    if result.returncode != 0:
        raise AssertionError(f"git {' '.join(args)} failed: {result.stderr or result.stdout}")
    return result.stdout.strip()


class LandTests(unittest.TestCase):
    def setUp(self):
        # Ignore the machine's global git config (filters/hooks) so the test is
        # about land.py's git operations, not local LFS startup cost.
        config = mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"})
        config.start()
        self.addCleanup(config.stop)
        self.temp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(self.temp.cleanup)
        self.tmp = pathlib.Path(self.temp.name)
        self.remote = self.tmp / "remote.git"
        git(self.tmp, "init", "--bare", "--initial-branch=main", str(self.remote))
        self.work = self.tmp / "work"
        git(self.tmp, "clone", str(self.remote), str(self.work))
        git(self.work, "config", "user.name", "t")
        git(self.work, "config", "user.email", "t@t")
        (self.work / "base.txt").write_text("base\n")
        git(self.work, "add", "-A")
        git(self.work, "commit", "-m", "base")
        git(self.work, "push", "origin", "main")
        git(self.work, "checkout", "-b", "zeron/change")
        (self.work / "change.txt").write_text("change\n")
        git(self.work, "add", "-A")
        git(self.work, "commit", "-m", "change")
        self.original = git(self.work, "rev-parse", "HEAD")

    def remote_file(self, path):
        return git(self.remote, "show", f"main:{path}")

    def test_lands_a_branch_on_main(self):
        message = land.land(self.work, checks=["test -f change.txt"])
        self.assertIn("landed", message)
        self.assertEqual(self.remote_file("change.txt"), "change")
        self.assertEqual(git(self.remote, "rev-parse", "main"), git(self.work, "rev-parse", "HEAD"))

    def test_another_landing_makes_it_rebase_and_retry(self):
        other = self.tmp / "other"
        git(self.tmp, "clone", str(self.remote), str(other))
        git(other, "config", "user.name", "t")
        git(other, "config", "user.email", "t@t")
        (other / "other.txt").write_text("other\n")
        git(other, "add", "-A")
        git(other, "commit", "-m", "other")
        git(other, "push", "origin", "main")

        real_push = land.push
        state = {"moved": False}

        def racing_push(repo, remote, branch):
            if not state["moved"]:
                state["moved"] = True
                # A second machine land while this one is about to push.
                (other / "raced.txt").write_text("raced\n")
                git(other, "pull", "--rebase", "origin", "main")
                git(other, "add", "-A")
                git(other, "commit", "-m", "raced")
                git(other, "push", "origin", "main")
            return real_push(repo, remote, branch)

        old_push = land.push
        land.push = racing_push
        try:
            message = land.land(self.work)
        finally:
            land.push = old_push
        self.assertIn("landed", message)
        self.assertEqual(self.remote_file("other.txt"), "other")
        self.assertEqual(self.remote_file("raced.txt"), "raced")
        self.assertEqual(self.remote_file("change.txt"), "change")

    def test_a_failed_check_restores_the_branch_and_leaves_the_remote_alone(self):
        before = git(self.remote, "rev-parse", "main")
        with self.assertRaisesRegex(land.LandError, "check failed"):
            land.land(self.work, checks=["false"])
        self.assertEqual(git(self.remote, "rev-parse", "main"), before)
        self.assertEqual(git(self.work, "rev-parse", "HEAD"), self.original)

    def test_a_dirty_tree_is_refused(self):
        (self.work / "change.txt").write_text("uncommitted\n")
        with self.assertRaisesRegex(land.LandError, "not clean"):
            land.land(self.work)
        self.assertEqual(git(self.remote, "show", "main:base.txt"), "base")

    def test_the_lock_is_shared_by_the_repository(self):
        path = land.lock_path(self.work)
        self.assertEqual(path.name, "crosspond-land.lock")
        with land.land_lock(self.work):
            # Another process cannot take the lock while this one holds it.
            probe = subprocess.run(
                [sys.executable, "-c",
                 "import fcntl,sys; f=open(sys.argv[1],'a+'); "
                 "fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)", str(path)],
                capture_output=True, text=True, check=False)
            self.assertNotEqual(probe.returncode, 0)
        with open(path, "a+") as handle:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(handle, fcntl.LOCK_UN)


if __name__ == "__main__":
    unittest.main()
