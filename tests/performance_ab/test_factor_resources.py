"""Offline resource evidence checks; run only on the authorized Linux test host."""
import copy
import unittest

from factor_analyze import ROLES, verify_resources


class Fixture:
    def __init__(self):
        def processes(cpu):
            return {role: {"cpu_seconds": cpu, "start_ticks": index + 100, "rss_kib": 1024}
                    for index, role in enumerate(ROLES)}
        self.samples = [{"elapsed": 0.1, "processes": processes(10.2)},
                        {"elapsed": 0.8, "processes": processes(10.8)}]
        self.phase = {"direction": "D", "elapsed_seconds": 1.0, "verified_bytes": 2**30,
                      "resources": {"elapsed_seconds": 1.0, "sample_count": 2,
                                    "host_idle_percent": 10.0, "host_steal_percent": 0.0,
                                    "processes": {role: {"cpu_seconds": 1.0,
                                                         "cpu_percent_one_core": 100.0,
                                                         "rss_mean_mib": 1.0,
                                                         "rss_peak_sampled_mib": 1.0}
                                                  for role in ROLES},
                                    "endpoints": {"started_monotonic": 20.0,
                                                  "finished_monotonic": 21.0,
                                                  "clock_ticks_per_second": 100,
                                                  "processes_first": processes(10.0),
                                                  "processes_last": processes(11.0),
                                                  "pids": {role: index + 10 for index, role in enumerate(ROLES)},
                                                  "host_first": [100] * 8,
                                                  "host_last": [190, 100, 100, 110, 100, 100, 100, 100]}}}

    def read(self, relative):
        if relative != "trial/D-samples.json":
            raise ValueError("unexpected_fixture_path")
        return copy.deepcopy(self.samples)


class ResourceEvidenceTests(unittest.TestCase):
    def test_complete_endpoints_reconstruct_original_totals(self):
        fixture = Fixture()
        result = verify_resources(fixture, "trial", fixture.phase)
        self.assertTrue(result["cpu_endpoints_verified"])
        self.assertEqual(result["server_cpu_seconds"], 1.0)

    def test_historical_periodic_samples_keep_their_boundary(self):
        fixture = Fixture()
        del fixture.phase["resources"]["endpoints"]
        result = verify_resources(fixture, "trial", fixture.phase)
        self.assertFalse(result["cpu_endpoints_verified"])
        self.assertAlmostEqual(result["server_raw_cpu_seconds_lower_bound"], 0.6)

    def test_changed_cpu_totals_cannot_pass_periodic_lower_bound_only(self):
        fixture = Fixture()
        metric = fixture.phase["resources"]["processes"]["server"]
        metric.update(cpu_seconds=2.0, cpu_percent_one_core=200.0)
        with self.assertRaisesRegex(ValueError, "endpoint_cpu_seconds:server"):
            verify_resources(fixture, "trial", fixture.phase)

    def test_changed_duration_is_rejected(self):
        fixture = Fixture()
        fixture.phase["resources"]["endpoints"]["finished_monotonic"] = 22.0
        with self.assertRaisesRegex(ValueError, "endpoint_elapsed"):
            verify_resources(fixture, "trial", fixture.phase)

    def test_process_replacement_and_reused_pid_are_rejected(self):
        for mutation in ("start", "pid"):
            fixture = Fixture()
            endpoints = fixture.phase["resources"]["endpoints"]
            if mutation == "start":
                endpoints["processes_last"]["server"]["start_ticks"] += 1
            else:
                endpoints["pids"]["server"] = endpoints["pids"]["load"]
            with self.assertRaises(ValueError):
                verify_resources(fixture, "trial", fixture.phase)

    def test_host_totals_and_samples_outside_endpoints_are_rejected(self):
        for mutation in ("host", "sample"):
            fixture = Fixture()
            if mutation == "host":
                fixture.phase["resources"]["host_idle_percent"] = 20.0
            else:
                fixture.samples[0]["processes"]["server"]["cpu_seconds"] = 9.9
            with self.assertRaises(ValueError):
                verify_resources(fixture, "trial", fixture.phase)


if __name__ == "__main__":
    unittest.main()
