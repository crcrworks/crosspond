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

    def test_the_other_macos_suites_are_untouched(self):
        def runner_labels(body):
            runs_on = body["runs-on"]
            labels = runs_on if isinstance(runs_on, list) else [runs_on]
            return " ".join(labels).lower()

        macos = [job for job, body in jobs("macos.yml").items()
                 if "macos" in runner_labels(body)]
        self.assertEqual(sorted(macos), ["ios-tests", "macos-native"])
        # ...and plan.py still turns both on.
        self.assertEqual(sorted(plan.SUITE_JOBS["macos"] + plan.SUITE_JOBS["ios"]),
                         [("ios-core", "linux"), ("ios-tests", "macos"), ("macos-native", "macos")])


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


class MacOSSelfHostedTests(unittest.TestCase):
    """macos-native and ios-tests run on the dedicated self-hosted Mac runner.

    The repository is public, so the label is a trust boundary, and the host
    keeps tools, caches and workspace between jobs: every one of those
    assumptions is guarded in the workflow, as for zgx-build and TestFlight.
    """

    def setUp(self):
        self.workflow = spec("macos.yml")
        self.native = self.workflow["jobs"]["macos-native"]
        self.ios = self.workflow["jobs"]["ios-tests"]

    def _step(self, job, name):
        matches = [step for step in job["steps"] if step.get("name") == name]
        self.assertEqual(len(matches), 1, name)
        return matches[0]

    def test_self_hosted_jobs_run_on_the_dedicated_runner(self):
        for name, job in (("macos-native", self.native), ("ios-tests", self.ios)):
            with self.subTest(job=name):
                self.assertEqual(job["runs-on"],
                                 ["self-hosted", "macOS", "ARM64", "crosspond-ios"])

    def test_ios_core_stays_on_linux(self):
        self.assertEqual(self.workflow["jobs"]["ios-core"]["runs-on"], "ubuntu-24.04")

    def test_workflow_has_no_direct_untrusted_trigger(self):
        triggers = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(set(triggers), {"workflow_call"})
        self.assertNotIn("pull_request", triggers)

    def test_self_hosted_jobs_queue_without_cancelling(self):
        for name, job in (("macos-native", self.native), ("ios-tests", self.ios)):
            with self.subTest(job=name):
                concurrency = job["concurrency"]
                self.assertIn(name, concurrency["group"])
                self.assertIs(concurrency["cancel-in-progress"], False)

    def test_workspace_residue_is_cleaned_at_start_and_end(self):
        for name, job in (("macos-native", self.native), ("ios-tests", self.ios)):
            with self.subTest(job=name):
                start = self._step(job, "clean self-hosted workspace residue")["run"]
                self.assertIn("git clean -ffdx", start)
                cleanup = self._step(job, "clean up temporary caches and workspace")
                self.assertEqual(" ".join(cleanup["if"].split()), "always()")
                self.assertIn("$CARGO_HOME", cleanup["run"])
                self.assertIn('"${GITHUB_REF:-}" != "refs/heads/main"', cleanup["run"])
                self.assertIn("$GITHUB_WORKSPACE/target", cleanup["run"])

    def test_caches_are_confined_to_the_workspace_cargo_home(self):
        for name, job in (("macos-native", self.native), ("ios-tests", self.ios)):
            with self.subTest(job=name):
                self.assertIn(".cache/cargo", job["env"]["CARGO_HOME"])
                rust_cache = next(step for step in job["steps"]
                                  if step.get("uses", "").startswith("Swatinem/rust-cache"))
                self.assertIs(rust_cache["with"]["cache-bin"], False)
                self.assertEqual(rust_cache["with"]["save-if"],
                                 "${{ github.ref == 'refs/heads/main' }}")

    def test_existing_tools_are_verified_and_pinned(self):
        for name, job in (("macos-native", self.native), ("ios-tests", self.ios)):
            with self.subTest(job=name):
                toolchain = next(step for step in job["steps"]
                                 if step.get("name", "").startswith("rust toolchain"))["run"]
                self.assertIn("RUSTUP_TOOLCHAIN", toolchain)
                self.assertIn("aarch64-apple-darwin", toolchain)
                preflight = self._step(job, "self-hosted Mac preflight")["run"]
                self.assertIn("uname -m", preflight)
                for tool in ("python3", "git"):
                    self.assertIn(tool, preflight)
        native_preflight = self._step(self.native, "self-hosted Mac preflight")["run"]
        for tool in ("cmake", "pkg-config", "python3"):
            self.assertIn(tool, native_preflight)
        ios_toolchain = self._step(
            self.ios, "rust toolchain (rust-toolchain.toml) + iOS simulator target")["run"]
        self.assertIn("target add", ios_toolchain)

    def test_ios_xcode_selection_does_not_use_sudo(self):
        select = self._step(self.ios, "Select Xcode and an available iPhone simulator")["run"]
        self.assertIn("DEVELOPER_DIR=", select)
        self.assertNotRegex(select, r"(?m)^\s*(?:sudo\s+)?xcode-select\s+-s\b")
        run_tests = self._step(self.ios, "Run iOS unit tests")["run"]
        self.assertIn("-derivedDataPath", run_tests)
        self.assertIn(".cache/ios-derived", run_tests)

    def test_existing_macos_and_ios_steps_remain(self):
        names = {step.get("name") for step in self.native["steps"]}
        for name in ("Build tests and the binaries", "Updater, preview, CoreText and command-line tests"):
            self.assertIn(name, names)
        names = {step.get("name") for step in self.ios["steps"]}
        for name in ("Build the Rust core for the simulator", "Run iOS unit tests", "Upload iOS test results"):
            self.assertIn(name, names)


class TestFlightRunnerTests(unittest.TestCase):
    """The TestFlight job runs on the dedicated self-hosted Mac.

    The repository is public, so a self-hosted label is only safe if
    nothing untrusted can reach it: the workflow must have no
    `pull_request` trigger, the job `if` must admit only a `main`
    dispatch and a `v*` tag push (reached via release.yml's
    `workflow_call`), the credentials must stay in the `apple-release`
    environment, and no other workflow may pick up the label
    (zgx-build.yml and macos.yml are the other admitted users:
    `workflow_call` only, guarded by ZgxBuildMacSelfHostedTests and
    MacOSSelfHostedTests above).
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

    def test_release_calls_internal_testflight_after_publish(self):
        job = jobs("release.yml")["testflight"]
        self.assertEqual(job["needs"], "publish")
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
