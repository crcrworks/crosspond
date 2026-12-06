#!/usr/bin/env python3
"""The Luau UI tests, in parallel: `zgx test ui` runs one file after another, on
one thread, and a whole run is 8-15 minutes of it (each of the ~1,670 tests
mounts the app again, which compiles its modules again).

`zgx test <dir>` runs every `*.test.luau` under `<dir>`, and a test file needs
nothing of another file's: so this gives each worker a directory of its own --
the app's files, hardlinked (no copy, no second build) but for the tests -- and
hands it one test file at a time. Each worker is then a `zgx test` of its own,
and the files it ran are the only ones there.

    scripts/ci/zgx-ui-parallel.py apps/zgx/ui -j 8

The lines it prints are `zgx test`'s own (`ok <name> (<ms>)`, `FAIL <name>
(<file>)`), so scripts/ci/test-zgx.sh's summary and known failures read them as
they read a plain run's. With a `--filter` it runs the one `zgx test` instead:
a name filter cannot be split over workers.
"""
import argparse
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

TESTS = ".test.luau"


def mirror(app: pathlib.Path, root: pathlib.Path, n: int) -> pathlib.Path:
    """The app's files as worker `n`'s directory, hardlinked, its tests left out."""
    dst = root / f"worker-{n}"
    for dirpath, _dirs, files in os.walk(app):
        rel = os.path.relpath(dirpath, app)
        here = dst if rel == "." else dst / rel
        here.mkdir(parents=True, exist_ok=True)
        for name in files:
            if name.endswith(TESTS):
                continue
            os.link(os.path.join(dirpath, name), here / name)
    return dst


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("app", help="the app's directory, which holds app.luau")
    parser.add_argument("--zgx", default="zgx", help="the zgx CLI (default: on PATH)")
    parser.add_argument("-j", "--jobs", type=int, default=min(8, os.cpu_count() or 4))
    parser.add_argument(
        "--filter",
        default=None,
        help="a test name's part, as zgx test takes it (runs one process, as zgx test does)",
    )
    parser.add_argument("--keep", action="store_true", help="keep the workers' directories")
    args = parser.parse_args()

    app = pathlib.Path(args.app).resolve()
    if not (app / "app.luau").is_file():
        sys.exit(f"{app} holds no app.luau")
    if shutil.which(args.zgx) is None:
        sys.exit(f"no zgx at {args.zgx} (build one at the rev apps/zgx/Cargo.toml pins)")
    if args.filter is not None:
        return subprocess.run([args.zgx, "test", str(app), args.filter]).returncode
    files = sorted(app.rglob(f"*{TESTS}"))
    if not files:
        sys.exit(f"no tests under {app} (files named *{TESTS})")
    jobs = max(1, min(args.jobs, len(files)))

    started = time.time()
    root = pathlib.Path(tempfile.mkdtemp(prefix="zgx-ui-parallel-"))
    try:
        workers = [mirror(app, root, n) for n in range(jobs)]
        print(f"# {len(files)} test files, {jobs} workers", file=sys.stderr)

        # A test file's bytes stand in for what it costs: the slowest start
        # first, so the last worker is not still going after the others are
        # done. (Tests that mount more are bigger; the spread is 0 ms to 10 s.)
        queue = sorted(files, key=lambda p: -p.stat().st_size)
        # Each file's lines as it ends, as `zgx test` prints its own: a run
        # that takes minutes says where it is.
        lock = threading.Lock()
        ran = 0
        failed = 0
        crashed: list[str] = []

        def one(n: int, path: pathlib.Path) -> None:
            nonlocal ran, failed
            rel = path.relative_to(app)
            here = workers[n] / rel
            here.parent.mkdir(parents=True, exist_ok=True)
            os.link(path, here)
            try:
                run = subprocess.run(
                    [args.zgx, "test", "."],
                    cwd=workers[n],
                    capture_output=True,
                    text=True,
                )
            finally:
                here.unlink()
            lines = [l for l in run.stdout.splitlines() if l.startswith(("ok ", "FAIL "))]
            with lock:
                for line in lines:
                    print(line, flush=True)
                    ran += 1
                    failed += line.startswith("FAIL ")
                # A worker whose file took the VM down has no test to blame:
                # name the file, as the runner does, and show why.
                if run.returncode != 0 and not any(l.startswith("FAIL ") for l in lines):
                    print(f"FAIL (file) ({rel})")
                    for line in run.stderr.splitlines()[-20:]:
                        print("     " + line)
                    ran += 1
                    failed += 1
                    crashed.append(str(rel))

        def worker(n: int, mine: list[pathlib.Path]) -> None:
            for path in mine:
                one(n, path)

        with ThreadPoolExecutor(max_workers=jobs) as pool:
            list(pool.map(lambda a: worker(*a), enumerate(queue[i::jobs] for i in range(jobs))))

        if crashed:
            print(f"# files that crashed the runner: {', '.join(crashed)}", file=sys.stderr)
        print(f"{ran - failed} passed, {failed} failed", file=sys.stderr)
        print(f"# {time.time() - started:.1f}s in all", file=sys.stderr)
        return 1 if failed else 0
    finally:
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
