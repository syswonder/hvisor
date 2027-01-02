import json
import subprocess
import sys
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

from ci_resources import ResourceError, load_policy, select_profile
from ci_scheduler import (
    StateStore,
    claim_next,
    claim_observed,
    complete_bid,
    finalize_state,
    initial_state,
    monitor,
    order_bids,
    stop_dispatch,
)
from discover_platforms import discover

JENKINS_DIR = Path(__file__).resolve().parents[1]


def matrix_bids():
    # Exercise the rolling queue with compile targets and integration-only BIDs.
    compile_bids = [item["bid"] for item in discover()]
    return [*compile_bids, "x86_64/qemu_asterinas", "aarch64/rk3588-seaway"]


def make_state():
    policy = load_policy(JENKINS_DIR / "resource_policy.json")
    profile = select_profile(policy, 13000)
    profile["slots"] = 2
    return initial_state(
        matrix_bids(),
        policy,
        profile,
        {
            "effective_available_mib": 13000,
            "monotonic": 0,
            "cgroup_events": {"oom_kill": 0},
        },
    )


class QueueTests(unittest.TestCase):
    def test_rolling_slot_refill_and_failure_isolation(self):
        state = make_state()
        a = claim_next(state, "slot-1", 13000, 0)["bid"]
        b = claim_next(state, "slot-2", 13000, 1)["bid"]
        self.assertEqual(a, "aarch64/rk3588-seaway")
        self.assertEqual(b, "x86_64/qemu_asterinas")
        # An ordinary failure frees one slot while the long second test runs.
        complete_bid(state, "slot-1", a, "FAILURE", 5)
        c = claim_next(state, "slot-1", 13000, 6)["bid"]
        self.assertEqual(c, "aarch64/qemu-gicv3")
        self.assertEqual(state["active"]["slot-2"]["bid"], b)
        self.assertEqual(state["peak_active"], 2)
        complete_bid(state, "slot-1", c, "SUCCESS", 7)
        complete_bid(state, "slot-2", b, "SUCCESS", 8)
        while (item := claim_next(state, "slot-1", 13000, 9))["status"] == "run":
            complete_bid(state, "slot-1", item["bid"], "SUCCESS", 10)
        report = finalize_state(state)
        self.assertEqual(report["total"], len(matrix_bids()))
        self.assertEqual(
            report["counts"],
            {
                "SUCCESS": len(matrix_bids()) - 1,
                "FAILURE": 1,
                "ABORTED": 0,
                "NOT_BUILT": 0,
            },
        )
        self.assertFalse(report["success"])
        self.assertEqual(report["unfinished_bids"], [])

    def test_pressure_pause_hysteresis_and_recovery(self):
        state = make_state()
        a = claim_next(state, "slot-1", 13000, 0)["bid"]
        self.assertEqual(claim_next(state, "slot-2", 4095, 5)["status"], "wait")
        self.assertEqual(claim_next(state, "slot-2", 4500, 10)["status"], "wait")
        complete_bid(state, "slot-1", a, "SUCCESS", 20)
        self.assertEqual(claim_next(state, "slot-1", 5119, 21)["status"], "wait")
        self.assertEqual(claim_next(state, "slot-2", 5120, 22)["status"], "run")
        self.assertIsNone(state["paused_since"])

    def test_pressure_timeout_does_not_fake_success(self):
        state = make_state()
        a = claim_next(state, "slot-1", 13000, 0)["bid"]
        self.assertEqual(claim_next(state, "slot-2", 2000, 0)["status"], "wait")
        self.assertEqual(claim_next(state, "slot-2", 2000, 300)["status"], "stopped")
        complete_bid(state, "slot-1", a, "SUCCESS", 310)
        self.assertEqual(claim_next(state, "slot-1", 13000, 311)["status"], "stopped")
        report = finalize_state(state)
        self.assertFalse(report["success"])
        self.assertEqual(report["counts"]["NOT_BUILT"], len(matrix_bids()) - 1)
        self.assertIn("CI_RESOURCE_PRESSURE", report["stop_reason"])

    def test_abort_finalizes_active_and_pending_without_replay(self):
        state = make_state()
        a = claim_next(state, "slot-1", 13000, 0)["bid"]
        b = claim_next(state, "slot-2", 13000, 0)["bid"]
        with self.assertRaisesRegex(ResourceError, "unfinished BID"):
            claim_next(state, "slot-1", 13000, 1)
        with self.assertRaisesRegex(ResourceError, "unknown worker"):
            claim_next(state, "slot-3", 13000, 1)
        complete_bid(state, "slot-1", a, "SUCCESS", 1)
        complete_bid(state, "slot-1", a, "SUCCESS", 2)  # Idempotent receipt.
        with self.assertRaises(ResourceError):
            complete_bid(state, "slot-1", a, "FAILURE", 3)
        stop_dispatch(state, "monitor failed")
        report = finalize_state(state)
        self.assertEqual(report["results"][b]["result"], "ABORTED")
        self.assertEqual(report["counts"]["NOT_BUILT"], len(matrix_bids()) - 2)
        self.assertEqual(len(report["unfinished_bids"]), len(matrix_bids()) - 1)
        self.assertEqual(finalize_state(state), report)

    def test_bid_validation(self):
        with self.assertRaises(ResourceError):
            order_bids(["a/b", "a/b"], [])
        with self.assertRaises(ResourceError):
            order_bids(["a/b"], ["x/y"])
        with self.assertRaises(ResourceError):
            order_bids(["a/../escape"], [])

    def test_claim_detects_incident_even_when_monitor_was_interrupted(self):
        state = make_state()
        claim = claim_observed(
            state,
            "slot-1",
            {
                "effective_available_mib": 13000,
                "monotonic": 1,
                "cgroup_events": {"oom_kill": 1},
            },
        )
        self.assertEqual(claim["status"], "stopped")
        self.assertCountEqual(state["pending"], matrix_bids())


class StateStoreTests(unittest.TestCase):
    def test_concurrent_processes_cannot_duplicate_bids(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = StateStore(Path(tmp) / "state.json")
            store.create(make_state())
            with self.assertRaises(ResourceError):
                store.create(make_state())

            # Real, independent Python processes contend for the same flock.
            code = """
import json, sys
from pathlib import Path
from ci_scheduler import StateStore, claim_next
store = StateStore(Path(sys.argv[1]))
with store.transaction() as state:
    result = claim_next(state, sys.argv[2], 13000, 0)
print(json.dumps(result))
"""
            processes = [
                subprocess.Popen(
                    [sys.executable, "-c", code, str(store.path), worker],
                    cwd=JENKINS_DIR,
                    stdout=subprocess.PIPE,
                    text=True,
                )
                for worker in ("slot-1", "slot-2")
            ]
            claims = [json.loads(proc.communicate(timeout=10)[0]) for proc in processes]
            self.assertTrue(all(proc.returncode == 0 for proc in processes))
            self.assertEqual(len({claim["bid"] for claim in claims}), 2)
            with store.transaction(write=False) as state:
                self.assertEqual(len(state["active"]), 2)
                self.assertEqual(state["peak_active"], 2)

    def test_all_bids_execute_once_with_concurrent_workers(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = StateStore(Path(tmp) / "state.json")
            store.create(make_state())

            def drain(worker):
                seen = []
                while True:
                    with store.transaction() as state:
                        item = claim_next(state, worker, 13000, time.monotonic())
                    if item["status"] == "done":
                        return seen
                    self.assertEqual(item["status"], "run")
                    seen.append(item["bid"])
                    time.sleep(0.005)
                    with store.transaction() as state:
                        complete_bid(
                            state, worker, item["bid"], "SUCCESS", time.monotonic()
                        )

            with ThreadPoolExecutor(max_workers=2) as pool:
                first, second = pool.map(drain, ("slot-1", "slot-2"))
            expected = matrix_bids()
            self.assertCountEqual(first + second, expected)
            with store.transaction() as state:
                report = finalize_state(state)
            self.assertTrue(report["success"])
            self.assertEqual(report["peak_active"], 2)
            self.assertEqual(report["counts"]["SUCCESS"], len(expected))

    def test_monitor_records_and_stops_dispatch_on_incident(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            store = StateStore(directory / "state.json")
            store.create(make_state())
            stop_file = directory / "monitor.stop"
            stop_file.touch()
            output = directory / "metrics.jsonl"
            with (
                patch(
                    "ci_scheduler.snapshot",
                    return_value={
                        "effective_available_mib": 2000,
                        "monotonic": 1,
                        "cgroup_events": {"oom_kill": 1},
                    },
                ),
                patch("ci_scheduler.cpu_times", return_value=None),
                patch("ci_scheduler.signal.signal"),
            ):
                monitor(store, output, stop_file)
            self.assertEqual(len(output.read_text().splitlines()), 1)
            with store.transaction(write=False) as state:
                self.assertIn("CI_RESOURCE_INCIDENT", state["stop_reason"])

    def test_monitor_pauses_refill_when_memory_dips_with_all_slots_active(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            store = StateStore(directory / "state.json")
            store.create(make_state())
            with store.transaction() as state:
                first = claim_next(state, "slot-1", 13000, 0)["bid"]
                claim_next(state, "slot-2", 13000, 1)
            stop_file = directory / "monitor.stop"
            stop_file.touch()
            with (
                patch(
                    "ci_scheduler.snapshot",
                    return_value={
                        "effective_available_mib": 4095,
                        "monotonic": 2,
                    },
                ),
                patch("ci_scheduler.cpu_times", return_value=None),
                patch("ci_scheduler.signal.signal"),
            ):
                monitor(store, directory / "metrics.jsonl", stop_file)

            with store.transaction() as state:
                complete_bid(state, "slot-1", first, "SUCCESS", 3)
                self.assertEqual(claim_next(state, "slot-1", 5119, 4)["status"], "wait")
                self.assertEqual(claim_next(state, "slot-1", 5120, 5)["status"], "run")

    def test_unexpected_monitor_interrupt_is_not_a_normal_stop(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            store = StateStore(directory / "state.json")
            store.create(make_state())
            handlers = []

            def register(signum, handler):
                handlers.append(handler)

            def observed():
                handlers[0](None, None)
                return {
                    "effective_available_mib": 13000,
                    "monotonic": 1,
                    "cgroup_events": {"oom_kill": 0},
                }

            with (
                patch("ci_scheduler.snapshot", side_effect=lambda **kwargs: observed()),
                patch("ci_scheduler.cpu_times", return_value=None),
                patch("ci_scheduler.signal.signal", side_effect=register),
            ):
                with self.assertRaisesRegex(ResourceError, "MONITOR_INTERRUPTED"):
                    monitor(
                        store, directory / "metrics.jsonl", directory / "monitor.stop"
                    )

    def test_cli_lifecycle_with_foreground_monitor(self):
        # Exercise the exact command-line contract used by the Jenkins workers.
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            policy = json.loads((JENKINS_DIR / "resource_policy.json").read_text())
            policy.update(poll_seconds=1, wait_timeout_seconds=2)
            policy_path = directory / "policy.json"
            bids_path = directory / "bids.json"
            maintenance_bids_path = directory / "maintenance-bids.json"
            state_path = directory / "state.json"
            stop_file = directory / "monitor.stop"
            metrics = directory / "metrics.jsonl"
            policy_path.write_text(json.dumps(policy))
            held_bid = "aarch64/rk3588-seaway"
            bids = [bid for bid in matrix_bids() if bid != held_bid]
            bids_path.write_text(json.dumps(bids))
            maintenance_bids_path.write_text(json.dumps([held_bid]))
            (directory / "meminfo").write_text(
                f"MemTotal: {15360 * 1024} kB\nMemAvailable: {13000 * 1024} kB\n",
                encoding="utf-8",
            )
            cli_with_fixture = """
import sys
from functools import partial
from pathlib import Path

import ci_resources

fixture = Path(sys.argv.pop(1))
ci_resources.snapshot = partial(ci_resources.snapshot, proc_root=fixture, cgroup_root=fixture)
ci_resources.jenkins_service_status = lambda: {}
from ci_scheduler import main

raise SystemExit(main())
"""

            def command(name, *args):
                return [
                    sys.executable,
                    "-c",
                    cli_with_fixture,
                    str(directory),
                    name,
                    "--state",
                    str(state_path),
                    *map(str, args),
                ]

            def invoke(name, *args):
                result = subprocess.run(
                    command(name, *args),
                    capture_output=True,
                    text=True,
                    timeout=10,
                    cwd=JENKINS_DIR,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                return json.loads(result.stdout) if result.stdout else None

            setup = invoke(
                "init",
                "--policy",
                policy_path,
                "--bids",
                bids_path,
                "--maintenance-bids",
                maintenance_bids_path,
            )
            with state_path.open() as stream:
                pending = json.load(stream)["pending"]
            self.assertNotIn(held_bid, pending)
            self.assertEqual(pending[0], "x86_64/qemu_asterinas")
            self.assertEqual(setup["profile"]["slots"], 3)
            self.assertEqual(setup["available_mib"], 13000)
            sampler = subprocess.Popen(
                command("monitor", "--output", metrics, "--stop-file", stop_file),
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                cwd=JENKINS_DIR,
            )
            try:

                def drain(worker):
                    seen = []
                    while True:
                        claim = invoke("claim", "--worker", worker)
                        if claim["status"] == "done":
                            return seen
                        self.assertEqual(claim["status"], "run")
                        bid = claim["bid"]
                        seen.append(bid)
                        # No Hvisor build or QEMU/board command is executed.
                        time.sleep(0.01)
                        invoke(
                            "complete",
                            "--worker",
                            worker,
                            "--bid",
                            bid,
                            "--result",
                            "SUCCESS",
                        )

                with ThreadPoolExecutor(max_workers=3) as pool:
                    seen = [
                        bid
                        for batch in pool.map(drain, ("slot-1", "slot-2", "slot-3"))
                        for bid in batch
                    ]
                self.assertCountEqual(seen, bids)
            finally:
                stop_file.touch()
                try:
                    _, stderr = sampler.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    sampler.kill()
                    sampler.communicate()
                    raise
            self.assertEqual(sampler.returncode, 0, stderr.decode())
            result = invoke("finalize")
            summary = invoke("summarize", "--metrics", metrics)
            self.assertTrue(result["success"])
            self.assertEqual(result["peak_active"], 3)
            self.assertEqual(result["counts"]["SUCCESS"], len(bids))
            self.assertGreaterEqual(summary["samples"], 1)
            self.assertEqual(summary["malformed_samples"], 0)


if __name__ == "__main__":
    unittest.main()
