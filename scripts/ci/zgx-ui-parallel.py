#!/usr/bin/env python3
"""The Luau UI tests, in parallel: `zgx test ui` runs one file after another, on
one thread, and a whole run is about 12 minutes of it (each of the ~1,700 tests
mounts the app again, which compiles its modules again).

`zgx test <dir>` runs every `*.test.luau` under `<dir>`, and a test file needs
nothing of another file's: so this gives each worker a directory of its own --
the app's files, hardlinked (no copy, no second build) but for the tests -- and
hands it one test file at a time. Each worker is then a `zgx test` of its own,
and the files it ran are the only ones there. (A `TMPDIR` on another filesystem
-- a tmpfs `/tmp` -- cannot be hardlinked to, so there the app is copied once
per worker instead, and a line says so.)

    scripts/ci/zgx-ui-parallel.py apps/zgx/ui -j 8

The lines it prints are `zgx test`'s own (`ok <name> (<ms>)`, `FAIL <name>
(<file>)`), so scripts/ci/test-zgx.sh's summary and known failures read them as
they read a plain run's. A file that takes the runner down has no test to blame,
so it is printed as `FAIL (file) (<path>)` with the tail of its stderr, and the
run exits 1 either way. With a `--filter` it runs the one `zgx test` instead: a
name filter cannot be split over workers.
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


def links_to(app: pathlib.Path, root: pathlib.Path) -> bool:
    """Whether a file of `app` can be hardlinked into `root`: a `TMPDIR` on
    another filesystem (a tmpfs `/tmp`) cannot, and its workers get copies."""
    probe = root / ".link-probe"
    try:
        os.link(app / "app.luau", probe)
    except OSError:
        return False
    finally:
        probe.unlink(missing_ok=True)
    return True


def put(src: pathlib.Path, dst: pathlib.Path, copy: bool) -> None:
    """`src` as `dst`: a hardlink, or a copy where the filesystems differ."""
    if copy:
        shutil.copy2(src, dst)
    else:
        os.link(src, dst)


def mirror(app: pathlib.Path, root: pathlib.Path, n: int, copy: bool) -> pathlib.Path:
    """The app's files as worker `n`'s directory, its tests left out."""
    dst = root / f"worker-{n}"
    for dirpath, _dirs, files in os.walk(app):
        rel = os.path.relpath(dirpath, app)
        here = dst if rel == "." else dst / rel
        here.mkdir(parents=True, exist_ok=True)
        for name in files:
            if name.endswith(TESTS):
                continue
            put(pathlib.Path(dirpath) / name, here / name, copy)
    return dst


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "app",
        help="the app's directory, which holds app.luau (relative to the working directory)",
    )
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
    # The zgx CLI runs `zgx test` in the directory it is given (each worker's
    # cwd is one), so a name filter is one process there, as `zgx test ui` runs
    # it, and not split over workers (a filter cannot be).
    flat = app if args.app != "." else pathlib.Path(".")
    if args.filter is not None:
        return subprocess.run([args.zgx, "test", str(flat), args.filter]).returncode
    files = sorted(app.rglob(f"*{TESTS}"))
    if not files:
        sys.exit(f"no tests under {app} (files named *{TESTS})")
    jobs = max(1, min(args.jobs, len(files)))

    started = time.time()
    root = pathlib.Path(tempfile.mkdtemp(prefix="zgx-ui-parallel-"))
    try:
        copy = not links_to(app, root)
        if copy:
            print(f"# {root} cannot hold hardlinks; copying the app", file=sys.stderr)
        workers = [mirror(app, root, n, copy) for n in range(jobs)]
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
            put(path, here, copy)
            try:
                run = subprocess.run(
                    [args.zgx, "test", "."],
                    cwd=workers[n],
                    capture_output=True,
                    text=True,
                )
            finally:
                here.unlink()
            lines = [line for line in run.stdout.splitlines() if line.startswith(("ok ", "FAIL "))]
            with lock:
                for line in lines:
                    print(line, flush=True)
                    ran += 1
                    failed += line.startswith("FAIL ")
                # A worker whose file took the VM down has no test to blame:
                # name the file, as the runner does, and show why.
                if run.returncode != 0 and not any(
                    line.startswith("FAIL ") for line in lines
                ):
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
        if args.keep:
            print(f"# kept {root}", file=sys.stderr)
        else:
            shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
