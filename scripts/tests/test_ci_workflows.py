"""The CI workflows' own safeguards: bounded jobs, bounded test steps, and the
runners the `zgx` suite no longer buys.

Issue #460: a job that wedged on a hosted runner was billed to GitHub's 6-hour
limit and left no log, and one macOS job (`zgx-macos`) was 93% of the macOS
bill with nothing to show for it. So every job that runs steps declares a
`timeout-minutes`, and the steps that do the long work declare a shorter one,
so a wedge is a failed step with its log rather than a silent 6 hours.

The structural checks need PyYAML (as test_ci_plan.py's do); the ones that read
a workflow as text do not.
"""

import pathlib
import re
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github" / "workflows"
sys.path.insert(0, str(ROOT / "scripts" / "ci"))

import plan  # noqa: E402

# No job may sit on GitHub's 6-hour limit (360 minutes): the longest is the
# Windows release build at 150. A job that needs longer is a job to split.
MAX_JOB_MINUTES = 180
# ...but for these, which wait on the queue rather than work: `admit` holds a
# runner until its run's runners are free (admit.py gives up after 2 hours, and
# its 330 minutes leaves room for the 6-hour limit to be the last resort).
LONG_JOBS = {("ci.yml", "admit")}

# Steps that run a test suite or a build and must carry their own, shorter
# limit than their job: (workflow, step name). The workflow's own default is
# the job's timeout, which is what a wedge is billed to.
BOUNDED_STEPS = [
    ("zgx-tests.yml", "apps/zgx unit tests"),
    ("zgx-tests.yml", "apps/zgx integration tests"),
    ("zgx-tests.yml", "apps/zgx Luau UI tests"),
    ("ui-tests.yml", "Harness, engine, sync, update, doc, preview, MCP and voice tests"),
    ("release-profile-tests.yml", "Harness, engine, sync, update, doc and preview tests (release)"),
    ("cursor-compatibility.yml", "Harness, engine, sync, update, doc and preview tests"),
    ("windows.yml", "Harness, command line, updater and engine tests"),
    ("windows.yml", "Build tests"),
    ("macos.yml", "Updater, preview, CoreText and command-line tests"),
    ("macos.yml", "Build tests and the binaries"),
    ("macos.yml", "Run iOS unit tests"),
    ("weekly-tests.yml", "Every zeron-engine test binary"),
    ("weekly-tests.yml", "Crates without a runner"),
    ("voice-tests.yml", "Native audio and WebRTC AEC3"),
    ("android.yml", "assemble release APK and Play App Bundle"),
    ("android.yml", "Android unit tests"),
    ("android.yml", "run instrumented tests"),
]


def yaml_module():
    try:
        import yaml
    except ImportError:
        raise unittest.SkipTest("PyYAML not installed")
    return yaml


def spec(name):
    return yaml_module().safe_load((WORKFLOWS / name).read_text())


def files(*paths, patch=""):
    return [{"filename": p, "patch": patch} for p in paths]


def jobs(name):
    return spec(name)["jobs"]


class TimeoutTests(unittest.TestCase):
    def test_every_job_that_runs_steps_is_bounded(self):
        for path in sorted(WORKFLOWS.glob("*.yml")):
            for job, body in (spec(path.name)["jobs"] or {}).items():
                if "steps" not in body:  # a reusable workflow: its jobs carry the limits
                    continue
                with self.subTest(workflow=path.name, job=job):
                    self.assertIn("timeout-minutes", body,
                                  f"{path.name}:{job} would be billed to GitHub's 6-hour limit")
                    if (path.name, job) in LONG_JOBS:
                        continue
                    self.assertLessEqual(body["timeout-minutes"], MAX_JOB_MINUTES, f"{path.name}:{job}")

    def test_a_step_never_outlives_its_job(self):
        for path in sorted(WORKFLOWS.glob("*.yml")):
            for job, body in (spec(path.name)["jobs"] or {}).items():
                limit = body.get("timeout-minutes")
                for step in body.get("steps") or []:
                    if "timeout-minutes" not in step:
                        continue
                    with self.subTest(workflow=path.name, job=job, step=step.get("name")):
                        self.assertIsNotNone(limit, f"{path.name}:{job}")
                        self.assertLess(step["timeout-minutes"], limit,
                                        "a step limit at the job's own limit buys nothing")

    def test_the_long_test_steps_are_bounded(self):
        for workflow, step_name in BOUNDED_STEPS:
            found = [(job, step) for job, body in (jobs(workflow) or {}).items()
                     for step in body.get("steps") or [] if step.get("name") == step_name]
            with self.subTest(workflow=workflow, step=step_name):
                self.assertEqual(len(found), 1, f"{workflow}: no step named {step_name!r}")
                job, step = found[0]
                self.assertIn("timeout-minutes", step, f"{workflow}:{job}: {step_name}")

    def test_the_zgx_test_steps_are_short(self):
        """20-25 minutes against a step that takes 6-14: a wedge is a failure, not a bill."""
        for job, body in jobs("zgx-tests.yml").items():
            for step in body.get("steps") or []:
                if not step.get("name", "").startswith("apps/zgx"):
                    continue
                with self.subTest(job=job, step=step["name"]):
                    self.assertLessEqual(step["timeout-minutes"], 25)


class ZgxSuiteTests(unittest.TestCase):
    """Issue #460: the macOS job is gone; everything it ran stays."""

    def test_no_zgx_test_job_asks_for_a_mac_runner(self):
        for job, body in jobs("zgx-tests.yml").items():
            self.assertNotIn("macos", body["runs-on"].lower(), job)
        # ...and the macOS zgx jobs (builds, betas) still exist elsewhere.
        self.assertIn("macos", (WORKFLOWS / "zgx-build.yml").read_text().lower())

    def test_the_plan_reserves_no_mac_runner_for_zgx(self):
        runners = [runner for _, runner in plan.SUITE_JOBS["zgx"]]
        self.assertEqual(runners, ["linux"])

    def test_the_suites_it_ran_are_still_there(self):
        # The work, not the runner: linux keeps all three test steps, and the
        # plugin tests zgx-macos alone ran on macOS are in core-tests
        # (scripts/ci/test-core.sh lists `plugin_services`).
        text = (WORKFLOWS / "zgx-tests.yml").read_text()
        for step in ("scripts/ci/test-zgx.sh rust", "scripts/ci/test-zgx.sh tests",
                     "scripts/ci/test-zgx.sh ui"):
            self.assertIn(step, text)
        self.assertIn("plugin_services", (ROOT / "scripts/ci/test-core.sh").read_text())

    def test_the_other_macos_suites_use_the_self_hosted_runner(self):
        macos = [job for job, body in jobs("macos.yml").items()
                 if "macos" in str(body["runs-on"]).lower()]
        self.assertEqual(sorted(macos), ["ios-tests", "macos-native"])
        # ...and plan.py still turns both on.
        self.assertEqual(sorted(plan.SUITE_JOBS["macos"] + plan.SUITE_JOBS["ios"]),
                         [("ios-core", "linux"), ("ios-tests", "macos"), ("macos-native", "macos")])


class MacosSelfHostedTests(unittest.TestCase):
    """The macos.yml macOS jobs run on the dedicated self-hosted Mac.

    The repository is public, so the label is a trust boundary: ci.yml also
    triggers on pull_request, so both jobs admit only trusted events (fork
    PRs and the merge queue skip them, and plan.py stops selecting them).
    The host keeps tools, caches, workspace and temp state between jobs:
    every one of those assumptions is guarded in the workflow.
    """

    def setUp(self):
        self.workflow = spec("macos.yml")
        self.jobs = self.workflow["jobs"]

    def _step(self, job, name):
        matches = [step for step in self.jobs[job]["steps"] if step.get("name") == name]
        self.assertEqual(len(matches), 1, f"{job}: {name}")
        return matches[0]

    def test_macos_jobs_run_on_the_dedicated_self_hosted_runner(self):
        for job in ("macos-native", "ios-tests"):
            with self.subTest(job=job):
                self.assertEqual(self.jobs[job]["runs-on"],
                                 ["self-hosted", "macOS", "ARM64", "crosspond-ios"])
        self.assertEqual(self.jobs["ios-core"]["runs-on"], "ubuntu-24.04")

    def test_workflow_is_callable_only(self):
        triggers = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(set(triggers), {"workflow_call"})
        self.assertNotIn("pull_request", triggers)

    def test_job_if_admits_only_trusted_events(self):
        for job in ("macos-native", "ios-tests"):
            condition = " ".join(self.jobs[job]["if"].split())
            with self.subTest(job=job):
                self.assertIn("github.event_name == 'push' && github.ref == 'refs/heads/main'", condition)
                self.assertIn("github.event_name == 'schedule'", condition)
                self.assertIn("github.event_name == 'workflow_dispatch'", condition)
                self.assertIn("github.event_name == 'pull_request'", condition)
                self.assertIn("github.event.pull_request.head.repo.full_name == github.repository", condition)
                self.assertNotIn("merge_group", condition)
        self.assertIn("inputs.native", " ".join(self.jobs["macos-native"]["if"].split()))
        self.assertIn("inputs.ios", " ".join(self.jobs["ios-tests"]["if"].split()))

    def test_concurrency_queues_without_cancelling(self):
        for job in ("macos-native", "ios-tests"):
            concurrency = self.jobs[job]["concurrency"]
            with self.subTest(job=job):
                self.assertTrue(concurrency["group"])
                self.assertIs(concurrency["cancel-in-progress"], False)

    def test_caches_and_workspace_are_isolated_from_the_host_home(self):
        for job in ("macos-native", "ios-tests"):
            body = self.jobs[job]
            with self.subTest(job=job):
                self.assertIn(".cache/cargo", body["env"]["CARGO_HOME"])
                rust_cache = next(step for step in body["steps"]
                                  if step.get("uses", "").startswith("Swatinem/rust-cache"))
                self.assertIs(rust_cache["with"]["cache-bin"], False)
                cache_steps = [step for step in body["steps"]
                               if step.get("uses", "").startswith("actions/cache")]
                self.assertTrue(cache_steps)
                for step in cache_steps:
                    self.assertNotIn("~", step["with"]["path"])
                self.assertIn("git clean -ffdx",
                              self._step(job, "clean self-hosted workspace residue")["run"])
                cleanup = self._step(job, "clean up the self-hosted runner")
                self.assertEqual(" ".join(cleanup["if"].split()), "always()")
                self.assertIn('"${GITHUB_REF:-}" != "refs/heads/main"', cleanup["run"])
                self.assertIn("$CARGO_HOME", cleanup["run"])
                self.assertIn("target", cleanup["run"])

    def test_existing_tools_are_verified_and_pinned(self):
        toolchain_steps = {
            "macos-native": "rust toolchain (rust-toolchain.toml)",
            "ios-tests": "rust toolchain (rust-toolchain.toml) + iOS simulator target",
        }
        for job, step_name in toolchain_steps.items():
            run = self._step(job, step_name)["run"]
            with self.subTest(job=job):
                self.assertIn("unset RUSTUP_TOOLCHAIN", run)
                self.assertIn("RUSTUP_TOOLCHAIN", run)
                self.assertIn("aarch64-apple-darwin", run)
        self.assertIn("aarch64-apple-ios-sim",
                      self._step("ios-tests", toolchain_steps["ios-tests"])["run"])
        for job in ("macos-native", "ios-tests"):
            preflight = self._step(job, "self-hosted Mac preflight")["run"]
            with self.subTest(job=job):
                self.assertIn("arm64", preflight)
                self.assertIn("xcode-select -p", preflight)
                for tool in ("cmake", "pkg-config", "python3"):
                    self.assertIn(tool, preflight)

    def test_existing_steps_and_pass_records_are_preserved(self):
        native = {step.get("name") for step in self.jobs["macos-native"]["steps"]}
        for name in ("Install cargo-nextest", "Build tests and the binaries",
                     "Updater, preview, CoreText and command-line tests"):
            self.assertIn(name, native)
        ios = {step.get("name") for step in self.jobs["ios-tests"]["steps"]}
        for name in ("Select an available iPhone simulator", "Build the Rust core for the simulator",
                     "Run iOS unit tests", "Upload iOS test results"):
            self.assertIn(name, ios)
        self.assertIn("-only-testing:ZeronTests", self._step("ios-tests", "Run iOS unit tests")["run"])
        for job, suffix in (("macos-native", "-macos-native"), ("ios-tests", "-ios-tests")):
            step = self._step(job, "Record the pass (CI skips this job while its inputs stay the same)")
            self.assertEqual(step["with"]["key"], "${{ inputs.pass-key }}" + suffix)


class ZgxBuildMacSelfHostedTests(unittest.TestCase):
    """The zgx-build macOS job runs on the dedicated self-hosted Mac runner.

    The repository is public, so the label is a trust boundary, and the host
    keeps tools, keychains, caches and workspace between jobs: every one of
    those assumptions is guarded in the workflow.
    """

    def setUp(self):
        self.workflow = spec("zgx-build.yml")
        self.macos = self.workflow["jobs"]["macos"]

    def _step(self, name):
        matches = [step for step in self.macos["steps"] if step.get("name") == name]
        self.assertEqual(len(matches), 1, name)
        return matches[0]

    def test_macos_runs_on_the_dedicated_self_hosted_runner(self):
        self.assertEqual(self.macos["runs-on"],
                         ["self-hosted", "macOS", "ARM64", "crosspond-ios"])

    def test_zgx_build_has_no_untrusted_trigger(self):
        triggers = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(set(triggers), {"workflow_call"})
        self.assertNotIn("pull_request", triggers)

    def test_macos_concurrency_queues_without_cancelling(self):
        concurrency = self.macos["concurrency"]
        self.assertTrue(concurrency["group"])
        self.assertIs(concurrency["cancel-in-progress"], False)

    def test_keychain_is_temporary_and_cleaned_up(self):
        import_step = self._step("import Developer ID certificate")
        self.assertIn("mktemp -d", import_step["run"])
        self.assertIn("security list-keychains -d user >", import_step["run"])
        self.assertIn("ZGX_KEYCHAIN_SEARCH_LIST", import_step["run"])
        cleanup = self._step("clean up signing material and temporary caches")
        self.assertEqual(" ".join(cleanup["if"].split()), "always()")
        self.assertIn("security delete-keychain", cleanup["run"])
        self.assertIn('security list-keychains -d user -s "${restore[@]}"', cleanup["run"])
        self.assertIn("ac_api_key.p8", cleanup["run"])

    def test_caches_are_isolated_from_the_host_home(self):
        env = self.macos["env"]
        self.assertIn(".cache/zgx-ghostty", env["ZGX_GHOSTTY_CACHE"])
        self.assertIn(".cache/cargo", env["CARGO_HOME"])
        self.assertEqual(env["ZIG_GLOBAL_CACHE_DIR"],
                         env["ZGX_GHOSTTY_CACHE"] + "/zig-global")
        cache_steps = [step for step in self.macos["steps"]
                       if step.get("uses", "").startswith("actions/cache")]
        self.assertTrue(cache_steps)
        for step in cache_steps:
            path = step["with"]["path"]
            self.assertNotIn("~/Library/Caches", path)
            self.assertIn(".cache/", path)
            self.assertNotEqual(path, "${{ github.workspace }}/.cache/zig")
        self.assertIn("git clean -ffdx", self._step("clean self-hosted workspace residue")["run"])

    def test_rust_cache_is_confined_to_the_workspace_cargo_home(self):
        rust_cache = next(step for step in self.macos["steps"]
                          if step.get("uses", "").startswith("Swatinem/rust-cache"))
        self.assertIs(rust_cache["with"]["cache-bin"], False)
        cleanup = self._step("clean up signing material and temporary caches")["run"]
        self.assertIn("$CARGO_HOME", cleanup)
        self.assertIn('"${GITHUB_REF:-}" != "refs/heads/main"', cleanup)

    def test_existing_tools_are_verified_and_pinned(self):
        self.assertIn("RUSTUP_TOOLCHAIN",
                      self._step("rust toolchain (rust-toolchain.toml)")["run"])
        self.assertIn('echo "ZIG=$zig_bin"', self._step("pin and verify Zig 0.16.0")["run"])
        preflight = self._step("self-hosted Mac preflight")["run"]
        for tool in ("cmake", "pkg-config", "python3"):
            self.assertIn(tool, preflight)

    def test_packaging_does_not_touch_the_runner_users_python(self):
        env = self._step("package dmg")["env"]
        self.assertIn(".cache/python-user", env["PYTHONUSERBASE"])
        self.assertIn(".cache/pip", env["PIP_CACHE_DIR"])

    def test_signing_and_inspection_steps_remain(self):
        names = {step.get("name") for step in self.macos["steps"]}
        for name in ("import Developer ID certificate", "notary credentials",
                     "package dmg", "inspect the bundle"):
            self.assertIn(name, names)
        inspect = self._step("inspect the bundle")["run"]
        for check in ("codesign --verify", "spctl --assess", "stapler validate"):
            self.assertIn(check, inspect)

    def test_linux_and_windows_jobs_are_preserved(self):
        jobs_ = self.workflow["jobs"]
        self.assertEqual(jobs_["linux"]["runs-on"], "${{ matrix.runner }}")
        self.assertEqual(jobs_["windows"]["runs-on"], "windows-2025")


class ZgxBuildWindowsTests(unittest.TestCase):
    """Windows builds the two workspaces in parallel jobs and packages both."""

    def setUp(self):
        self.workflow = spec("zgx-build.yml")
        self.jobs = self.workflow["jobs"]

    def _step(self, job, name):
        matches = [step for step in self.jobs[job]["steps"] if step.get("name") == name]
        self.assertEqual(len(matches), 1, f"{job}: {name}")
        return matches[0]

    def test_engine_and_zgx_build_in_parallel_and_package_consumes_both(self):
        self.assertEqual(self.jobs["windows"]["needs"], ["windows-engine", "windows-zgx"])
        engine = self._step("windows-engine", "the engine, from this commit")["run"]
        self.assertIn("cargo build --release --locked -p zeron --bin zeron", engine)
        app = self._step("windows-zgx", "build the zgx app")
        self.assertEqual(app["working-directory"], "apps/zgx")
        self.assertEqual(app["env"]["ZERON_BETA_VERSION"], "${{ inputs.version }}")
        self.assertIn("--features beta", app["run"])
        uploads = {step["with"]["name"]: step["with"]["path"]
                   for new_job in ("windows-engine", "windows-zgx")
                   for step in self.jobs[new_job]["steps"]
                   if step.get("uses", "").startswith("actions/upload-artifact")}
        self.assertEqual(uploads["zgx-windows-engine-${{ runner.arch }}"], "target/release/zeron.exe")
        self.assertEqual(uploads["zgx-windows-zgx-${{ runner.arch }}"],
                         "apps/zgx/target/release/zeron-zgx.exe")
        downloads = {step["with"]["name"]
                     for step in self.jobs["windows"]["steps"]
                     if step.get("uses", "").startswith("actions/download-artifact")}
        self.assertEqual(downloads, {"zgx-windows-engine-${{ runner.arch }}",
                                     "zgx-windows-zgx-${{ runner.arch }}"})
        package = self._step("windows", "package installer and portable app")["run"]
        self.assertIn("-ZgxEngine $engine -ZgxApp $app", package)

    def test_hosted_rust_caches_skip_cargo_bin_and_follow_the_seed_input(self):
        for job in ("linux", "windows-engine", "windows-zgx"):
            rust_cache = next(step for step in self.jobs[job]["steps"]
                              if step.get("uses", "").startswith("Swatinem/rust-cache"))
            with self.subTest(job=job):
                self.assertIs(rust_cache["with"]["cache-bin"], False)
                self.assertEqual(rust_cache["with"]["cache-on-failure"],
                                 "${{ inputs.cache-on-failure }}")


class CacheSeedTests(unittest.TestCase):
    def setUp(self):
        self.workflow = spec("zgx-cache-seed.yml")

    def test_lockfile_drift_is_checked_before_any_build_or_cache_save(self):
        runs = "\n".join(step.get("run", "") for step in self.workflow["jobs"]["version"]["steps"])
        self.assertIn("cargo metadata --locked --format-version 1 >/dev/null", runs)
        self.assertIn("cargo metadata --locked --format-version 1 --manifest-path apps/zgx/Cargo.toml >/dev/null", runs)
        self.assertIs(self.workflow["jobs"]["zgx"]["with"]["cache-on-failure"], False)


class TestFlightRunnerTests(unittest.TestCase):
    """The TestFlight job runs on the dedicated self-hosted Mac.

    The repository is public, so a self-hosted label is only safe if
    nothing untrusted can reach it: the workflow must have no
    `pull_request` trigger, the job `if` must admit only a `main`
    dispatch and a `v*` tag push (reached via release.yml's
    `workflow_call`), the credentials must stay in the `apple-release`
    environment, and no other workflow may pick up the label
    (zgx-build.yml and macos.yml are the other admitted users: zgx-build is
    `workflow_call` only, guarded by ZgxBuildMacSelfHostedTests; macos.yml's
    jobs admit only trusted events and guard the persistent host, guarded by
    MacosSelfHostedTests above).
    """

    def test_upload_runs_on_the_dedicated_self_hosted_label(self):
        runs_on = jobs("testflight.yml")["upload"]["runs-on"]
        self.assertEqual(runs_on, ["self-hosted", "macOS", "ARM64", "crosspond-ios"])

    def test_no_other_workflow_uses_the_self_hosted_label(self):
        for path in sorted(WORKFLOWS.glob("*.yml")):
            if path.name in {"testflight.yml", "zgx-build.yml", "macos.yml"}:
                continue
            with self.subTest(workflow=path.name):
                self.assertNotIn("crosspond-ios", path.read_text(), path.name)

    def test_no_untrusted_trigger_can_reach_the_job(self):
        document = spec("testflight.yml")
        # PyYAML reads the bare key `on` as the boolean True (YAML 1.1).
        # Only a manual dispatch and a call from release.yml may enter;
        # the caller context the `if` sees is then checked below.
        triggers = document.get(True, document.get("on"))
        self.assertEqual(set(triggers), {"workflow_dispatch", "workflow_call"})

    def test_the_job_if_admits_only_main_dispatch_and_v_tag_push(self):
        upload = jobs("testflight.yml")["upload"]
        self.assertEqual(
            " ".join(upload["if"].split()),
            "(github.event_name == 'workflow_dispatch' && "
            "github.ref == 'refs/heads/main') || "
            "(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v'))")
        self.assertEqual(upload["environment"], "apple-release")


class UiParallelTests(unittest.TestCase):
    """Issue #460, lever 4: `test-zgx.sh ui` runs the files in parallel."""

    def setUp(self):
        self.script = (ROOT / "scripts/ci/test-zgx.sh").read_text()

    def test_the_ui_run_goes_through_the_parallel_runner(self):
        ui = self.script[self.script.index("  ui)"):]
        self.assertIn("zgx-ui-parallel.py", ui)
        self.assertIn("ZGX_UI_PARALLEL", ui, "no way to run it sequentially, to compare")

    def test_a_filter_is_still_one_process(self):
        # zgx-ui-parallel.py's own rule: a name filter cannot be split over workers.
        parallel = (ROOT / "scripts/ci/zgx-ui-parallel.py").read_text()
        self.assertIn('"--filter"', parallel)
        self.assertIn("args.filter is not None", parallel)

    def test_the_parallel_runner_prints_the_lines_the_summary_reads(self):
        parallel = (ROOT / "scripts/ci/zgx-ui-parallel.py").read_text()
        self.assertIn('startswith(("ok ", "FAIL "))', parallel)
        # A file that crashed the runner has no test to blame: it is named.
        self.assertIn("FAIL (file)", parallel)

    def test_the_runner_is_part_of_what_a_zgx_pass_covers(self):
        # The parallel runner decides what the UI step runs: a change to it
        # must rerun the suite, and must select it.
        import reuse
        self.assertTrue(any("zgx-ui-parallel.py" in p for p in reuse.SUITE_INPUTS["zgx"]))
        self.assertTrue(any("zgx-ui-parallel.py" in p for p in plan.ZGX_PATHS))

    def test_the_ui_arguments_are_the_ones_the_script_takes(self):
        parallel = (ROOT / "scripts/ci/zgx-ui-parallel.py").read_text()
        # The app directory is what --zgx, -j and --filter are arguments of.
        self.assertRegex(parallel, r'"app",\n?\s*(?:help=|\n)?')
        self.assertIn('"--zgx"', parallel)
        self.assertRegex(parallel, r'"-j", "--jobs"')


class PostMergeIntegrationTests(unittest.TestCase):
    """Issue #1146: direct ff-only main push is the internal path.

    External pull requests keep the fast pre-merge gate; main pushes run CI
    asynchronously after landing and supersede their own older runs. Release
    verification still gates publishing, and the trusted-only self-hosted Mac
    guards stay in place (MacosSelfHostedTests / TestFlightRunnerTests above).
    """

    def _eval_condition(self, condition, event_name, ref):
        expr = condition
        expr = expr.replace("github.event_name", repr(event_name))
        expr = expr.replace("github.ref", repr(ref))
        expr = expr.replace("&&", " and ").replace("||", " or ")
        return eval(expr, {"__builtins__": {}}, {})

    def test_ci_has_both_integration_entry_points(self):
        triggers = spec("ci.yml").get("on", spec("ci.yml").get(True))
        self.assertIn("pull_request", triggers)
        self.assertEqual(triggers["push"]["branches"], ["main"])
        self.assertIn("merge_group", triggers)
        self.assertIn("workflow_dispatch", triggers)
        self.assertIn("schedule", triggers)

    def test_a_new_main_push_cancels_the_superseded_main_run(self):
        condition = spec("ci.yml")["concurrency"]["cancel-in-progress"]
        if not isinstance(condition, str):
            self.fail(f"unexpected concurrency expression: {condition!r}")
        text = condition[len("${{"):-len("}}")].strip() if condition.startswith("${{") else condition
        cases = [
            ("pull_request", "refs/pull/1/merge", True),
            ("push", "refs/heads/main", True),
            ("push", "refs/heads/feature", False),
            ("schedule", "refs/heads/main", False),
            ("workflow_dispatch", "refs/heads/main", False),
        ]
        for event_name, ref, expected in cases:
            with self.subTest(event_name=event_name, ref=ref):
                self.assertIs(self._eval_condition(text, event_name, ref), expected)

    def test_main_push_ci_is_post_merge_full_tier(self):
        # The push trigger is on main and plan.py gives push runs the full tier;
        # the PR path keeps the fast tier.
        ci = (WORKFLOWS / "ci.yml").read_text()
        self.assertIn("push:\n    branches: [main]", ci)
        self.assertIn("scripts/ci/land.py", ci)
        self.assertTrue(plan.plan(files("crates/mcp/src/server.rs", patch="+let x = 1;"), "full")["windows"])
        self.assertFalse(plan.plan(files("crates/mcp/src/server.rs", patch="+let x = 1;"), "fast")["windows"])

    def test_release_verifies_rust_core_before_publishing(self):
        release = spec("release.yml")["jobs"]
        self.assertEqual(release["cursor-compatibility"]["uses"], "./.github/workflows/cursor-compatibility.yml")
        self.assertEqual(release["cursor-compatibility"]["with"], {"rust-tests": True})
        self.assertIn("cursor-compatibility", release["publish"]["needs"])
        self.assertIn("zgx", release["publish"]["needs"])

    def test_self_hosted_trust_guard_keeps_untrusted_events_out(self):
        # The post-merge main push is trusted; fork PRs and the merge queue are not.
        self.assertTrue(plan.self_hosted_runners_admitted("push", "refs/heads/main"))
        self.assertFalse(plan.self_hosted_runners_admitted("pull_request", "refs/pull/1/merge", fork=True))
        self.assertFalse(plan.self_hosted_runners_admitted("merge_group", "refs/heads/gh-readonly-queue/main/1"))


class TestFlightWorkflowTests(unittest.TestCase):
    """Release tags upload internal TestFlight builds via workflow_call; manual
    dispatches stay main-only for external testers and ad-hoc builds."""

    def test_it_is_both_callable_and_dispatchable(self):
        triggers = spec("testflight.yml").get("on", spec("testflight.yml").get(True))
        self.assertIn("workflow_call", triggers)
        self.assertIn("workflow_dispatch", triggers)
        call_audience = triggers["workflow_call"]["inputs"]["audience"]
        self.assertEqual(call_audience["type"], "string")
        self.assertEqual(call_audience["default"], "internal")
        dispatch_audience = triggers["workflow_dispatch"]["inputs"]["audience"]
        self.assertEqual(dispatch_audience["type"], "choice")
        self.assertEqual(dispatch_audience["options"], ["internal", "external"])

    def test_the_gate_is_main_for_dispatch_and_a_tag_for_call(self):
        # A called reusable workflow sees the caller's github context, so a
        # release.yml v* tag push reaches this job as event_name == 'push'.
        condition = jobs("testflight.yml")["upload"]["if"]

        def evaluate(event_name, ref):
            expr = re.sub(r"startsWith\(([^,]+),\s*'([^']*)'\)", r"\1.startswith('\2')", condition)
            expr = expr.replace("github.event_name", repr(event_name))
            expr = expr.replace("github.ref", repr(ref))
            expr = expr.replace("&&", " and ").replace("||", " or ")
            return eval(expr, {"__builtins__": {}}, {})

        cases = [
            (("workflow_dispatch", "refs/heads/main"), True),
            (("workflow_dispatch", "refs/heads/feature"), False),
            (("push", "refs/tags/v1.0.2"), True),
            (("push", "refs/tags/beta-v1.0.2"), False),
            (("push", "refs/heads/main"), False),
        ]
        for (event_name, ref), expected in cases:
            with self.subTest(event_name=event_name, ref=ref):
                self.assertIs(evaluate(event_name, ref), expected)

    def test_concurrency_moves_with_the_job(self):
        workflow = spec("testflight.yml")
        self.assertNotIn("concurrency", workflow)
        concurrency = jobs("testflight.yml")["upload"]["concurrency"]
        self.assertEqual(concurrency["group"], "testflight-release")
        self.assertIs(concurrency["cancel-in-progress"], False)

    def test_release_calls_internal_testflight_in_parallel(self):
        job = jobs("release.yml")["testflight"]
        self.assertEqual(job["needs"], ["version", "cursor-compatibility"])
        self.assertEqual(" ".join(job["if"].split()),
                         "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')")
        self.assertEqual(job["uses"], "./.github/workflows/testflight.yml")
        self.assertEqual(job["secrets"], "inherit")
        self.assertEqual(job["with"], {"audience": "internal"})

    def test_the_build_number_floor_is_unique_across_both_workflows(self):
        # A called workflow sees the caller's run number, which collides with the
        # standalone TestFlight workflow's own run number sequence; the run id is
        # unique across both.
        text = (WORKFLOWS / "testflight.yml").read_text()
        self.assertIn('build_floor="$((GITHUB_RUN_ID * 10 + GITHUB_RUN_ATTEMPT))"', text)
        self.assertNotIn("GITHUB_RUN_NUMBER * 10", text)


if __name__ == "__main__":
    unittest.main()
