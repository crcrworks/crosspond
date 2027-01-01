#!/usr/bin/env python3
"""Land a branch on `main` locally, without a pull request.

Self and bot work integrates directly on `main` as a fast-forward push:

    worktree -> local checks -> reviewer thread -> land.py -> ff-only push

`land.py` is the lightweight local merge queue for that flow (issue #1146):

  - a lock in the repository's git common directory serializes worktrees on
    this machine, so two bots do not rebase and push over each other;
  - `origin/main` is fetched and the branch is rebased onto it, so the push is
    a fast-forward and the history stays linear;
  - the `--check` commands (repeatable) run on the rebased tree before the
    push; a failing check leaves the remote untouched and restores the branch;
  - the push is a plain ff-only push (`git push <remote> HEAD:<branch>`), never
    forced. If another machine landed first, the rejected push is retried from
    a fresh fetch and rebase, up to `--max-attempts`.

GitHub pull requests remain the intake for external contributors. Their fast
CI runs on the pull request; direct `main` pushes run CI after landing, and a
red `main` is reverted immediately (see docs/reference/ci.md).
"""

from __future__ import annotations

import argparse
import fcntl
import os
import subprocess
import sys
from contextlib import contextmanager
from pathlib import Path


class LandError(RuntimeError):
    pass


def run_git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    result = subprocess.run(["git", "-C", str(repo), *args], text=True,
                            capture_output=True, check=False)
    if check and result.returncode != 0:
        detail = (result.stderr or result.stdout).strip()
        raise LandError(f"git {' '.join(args)} failed: {detail}")
    return result


def git_dir(repo: Path) -> Path:
    """The git common directory shared by every worktree of the repository."""
    common = run_git(repo, "rev-parse", "--git-common-dir").stdout.strip()
    path = Path(common)
    return path.resolve() if path.is_absolute() else (repo / path).resolve()


def lock_path(repo: Path) -> Path:
    return git_dir(repo) / "crosspond-land.lock"


@contextmanager
def land_lock(repo: Path):
    """Serialize landings from all worktrees on this machine."""
    path = lock_path(repo)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "a+") as handle:
        fcntl.flock(handle, fcntl.LOCK_EX)
        try:
            yield handle
        finally:
            fcntl.flock(handle, fcntl.LOCK_UN)


def push(repo: Path, remote: str, branch: str) -> subprocess.CompletedProcess:
    """A plain (never forced) push: the remote only accepts a fast-forward."""
    return run_git(repo, "push", remote, f"HEAD:refs/heads/{branch}", check=False)


def checkout_root(start: Path) -> Path:
    return Path(run_git(start, "rev-parse", "--show-toplevel").stdout.strip())


def ensure_clean(repo: Path) -> None:
    dirty = run_git(repo, "status", "--porcelain").stdout.strip()
    if dirty:
        raise LandError("working tree is not clean; commit or remove changes before landing:\n" + dirty)


def fetch_target(repo: Path, remote: str, branch: str) -> str:
    run_git(repo, "fetch", remote, branch)
    return run_git(repo, "rev-parse", "FETCH_HEAD").stdout.strip()


def is_ancestor(repo: Path, ancestor: str, descendant: str) -> bool:
    return run_git(repo, "merge-base", "--is-ancestor", ancestor, descendant, check=False).returncode == 0


def restore(repo: Path, original: str) -> None:
    run_git(repo, "rebase", "--abort", check=False)
    run_git(repo, "reset", "--hard", original, check=False)


def run_checks(repo: Path, checks: list[str]) -> None:
    for command in checks:
        print(f"check: {command}", flush=True)
        result = subprocess.run(command, shell=True, cwd=repo)
        if result.returncode != 0:
            raise LandError(f"check failed ({result.returncode}): {command}")


def land(repo: Path, remote: str = "origin", branch: str = "main",
         checks: list[str] | None = None, max_attempts: int = 5) -> str:
    """Rebase the current branch onto `<remote>/<branch>` and push it ff-only."""
    checks = checks or []
    if max_attempts < 1:
        raise LandError("max_attempts must be at least 1")
    repo = checkout_root(repo)
    ensure_clean(repo)
    original = run_git(repo, "rev-parse", "HEAD").stdout.strip()

    with land_lock(repo):
        for attempt in range(1, max_attempts + 1):
            target = fetch_target(repo, remote, branch)
            if target == original:
                return "already up to date"
            if is_ancestor(repo, original, target):
                # The branch has no commits beyond the target: nothing to land.
                if run_git(repo, "rev-parse", "HEAD").stdout.strip() == original:
                    restore(repo, target)
                    return "already up to date"
            if not is_ancestor(repo, target, "HEAD"):
                print(f"rebasing onto {remote}/{branch} ({target[:12]})", flush=True)
                rebase = run_git(repo, "rebase", target, check=False)
                if rebase.returncode != 0:
                    detail = (rebase.stderr or rebase.stdout).strip()
                    restore(repo, original)
                    raise LandError(f"rebase onto {remote}/{branch} failed:\n{detail}")
            head = run_git(repo, "rev-parse", "HEAD").stdout.strip()
            if head == target:
                return "already up to date"
            try:
                run_checks(repo, checks)
            except LandError:
                restore(repo, original)
                raise
            if not is_ancestor(repo, target, head):
                restore(repo, original)
                raise LandError("refusing a non-fast-forward push after rebase")

            result = push(repo, remote, branch)
            if result.returncode == 0:
                return f"landed {head[:12]} on {remote}/{branch}"

            # A plain push was rejected. If the remote moved, another landing
            # won the race: rebase on the new target and try again.
            latest = fetch_target(repo, remote, branch)
            if latest != target and attempt < max_attempts:
                print(f"{remote}/{branch} moved to {latest[:12]}; retrying", flush=True)
                continue
            detail = (result.stderr or result.stdout).strip()
            restore(repo, original)
            raise LandError(f"push to {remote}/{branch} was refused:\n{detail}")

    restore(repo, original)
    raise LandError(f"could not land after {max_attempts} attempts")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Rebase the current branch onto main and push it fast-forward.")
    parser.add_argument("--remote", default="origin", help="remote to fetch and push (default: origin)")
    parser.add_argument("--branch", default="main", help="target branch (default: main)")
    parser.add_argument("--check", action="append", default=[], metavar="CMD",
                        help="shell command to run on the rebased tree before pushing; repeatable")
    parser.add_argument("--max-attempts", type=int, default=5,
                        help="attempts when another landing moves the target first (default: 5)")
    args = parser.parse_args(argv)
    try:
        message = land(Path(os.getcwd()), args.remote, args.branch, args.check, args.max_attempts)
    except LandError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(message)
    return 0


if __name__ == "__main__":
    sys.exit(main())
