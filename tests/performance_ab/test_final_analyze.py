"""Synthetic evidence only. Run on the authorized Linux test machine."""
import copy
import tempfile
import unittest
from pathlib import Path

import final_analyze as fa


def stats(values):
    return {"count": len(values), "samples_ms": values, "p50_ms": fa.percentile(values, 50),
            "p95_ms": fa.percentile(values), "max_ms": max(values)}


def events(offsets, workers):
    samples = [{"index": j // workers if workers else j, "worker": j % workers if workers else -1,
                "scheduled_ns": offset, "started_ns": offset, "finished_ns": offset + 1_000_000,
                "attempted": True, "ok": True} for j, offset in enumerate(offsets)]
    n = len(samples)
    return {"scheduled": n, "attempts": n, "failures": 0, "late_over_1ms": 0,
            "completed_after_nominal_end": 0, "service_ms": stats([1] * n),
            "scheduled_completion_ms": stats([1] * n), "start_lateness_ms": stats([0] * n),
            "samples": samples}


def paced():
    blocks = events([j * 10**9 // 192 for j in range(5760)], 8)
    return dict(fixture="paced_v1", workers=8, blocks_per_worker_second=24, blocks_per_worker=720,
                block_bytes=262144, rotate_blocks=128, expected_blocks=5760, expected_bytes=1509949440,
                block_attempts=5760, block_failures=0, verified_bytes=1509949440, connections=48,
                offered_mbps=402.653184, probe_interval_ms=250, new_probe_offset_ms=1,
                established_probe_offset_ms=126, elapsed_seconds=30, measurement_tail_seconds=0,
                probe_collection_tail_seconds=0.001, probes_collected_seconds=29.998,
                bulk_finished_seconds=29.997, scheduled_window_padding_seconds=0.001,
                last_block_finished_seconds=blocks["samples"][-1]["finished_ns"] / 1e9,
                last_probe_finished_seconds=29.877, meter_elapsed_difference_seconds=1,
                missed_worker_slots=0, equal_rate_eligible=True, phase_deadline_seconds=60,
                block_results=blocks, event="finish", valid=True, mbps=402.653184, target_seconds=30,
                new_connection_first_echo=events([(250 * j + 1) * 10**6 for j in range(120)], 0),
                established_connection_echo=events([(250 * j + 126) * 10**6 for j in range(120)], 0))


def full(seconds):
    return dict(event="warmup" if seconds == 3 else "finish", target_seconds=seconds,
                elapsed_seconds=seconds, verified_bytes=2**25, block_attempts=8, block_failures=0,
                mbps=2**28 / seconds / 1e6, loaded_connect_first_echo_ms=stats([1, 2]),
                loaded_latency_attempts=2, loaded_latency_failures=0, valid=True,
                connections=8, workers=8, probe_collection_tail_seconds=0)


def attach_meter(phase, pids, start):
    def counters(cpu):
        return {role: {"start_ticks": pid, "cpu_seconds": cpu, "rss_kib": 1024}
                for role, pid in pids.items()}

    phase.update(measurement_start_unix_ns=start * 10**9, measurement_end_unix_ns=(start+30)*10**9)
    phase["resources"] = {
        "elapsed_seconds": 31, "sample_count": 2, "host_idle_percent": 0, "host_steal_percent": 0,
        "endpoints": {"clock_ticks_per_second": 100, "pids": pids, "started_monotonic": start,
                      "finished_monotonic": start + 31, "processes_first": counters(start),
                      "processes_last": counters(start + 1), "host_first": [0] * 8,
                      "host_last": [1] + [0] * 7},
        "processes": {role: {"cpu_seconds": 1, "cpu_percent_one_core": 100 / 31,
                             "rss_mean_mib": 1, "rss_peak_sampled_mib": 1} for role in pids}}
    return [{"elapsed": 0.1, "processes": counters(start)}, {"elapsed": 30, "processes": counters(start+1)}]


class Synthetic:
    """Share the immutable event arrays across windows. No benchmark files are produced."""

    def __init__(self, mode):
        self.hashes, self.read_files = set(fa.filenames(mode)), set()
        self.identity = {"elf": {k: k for k in fa.ELFS}}
        results = []
        self.data = {"status.json": {"state": "complete", "completed": 12},
                     "manifest.json": fa.manifest_for(mode, self.identity), "results.json": results}
        if mode == "paced":
            self.data["status.json"]["direct_only"] = False
        template = paced() if mode == "paced" else full(30)
        for index, (label, protocol, _, side) in enumerate([("direct", None, 0, None), *fa.ORDER]):
            pids = {"target": 2, "load": 10 + index * 3}
            if index:
                pids.update(server=pids["load"]+1, mihomo=pids["load"]+2)
            run = {"phases": []}
            for j, direction in enumerate(("U", "D")):
                phase = dict(template, direction=direction)
                run["phases"].append(phase)
                self.data[f"{label}/{direction}-samples.json"] = attach_meter(
                    phase, pids, 1000 + 100 * index + 40 * j)
            if mode == "paced":
                self.data[label + "/paced-result.json"] = dict(run)
            else:
                run["warmup"] = [dict(full(3), direction=d) for d in ("U", "D")]
                run["idle_latency"] = {"event": "idle_latency",
                                       "connect_first_echo_ms": dict(stats([1]*100), attempts=100, failures=0)}
            if index:
                self.config(label, run, protocol, side)
                run.update(protocol=protocol, label=label, implementation=side, server_pid=pids["server"])
                results.append(run)
            self.data[label + "/result.json"] = run

    def config(self, label, run, protocol, side):
        server = dict(listen="127.0.0.1", webapi_url="http://127.0.0.1:12345",
                      server_type="ssr" if protocol == "ssr" else "v2ray",
                      check_interval=60, submit_interval=60, redis_ip_limit_enable="false",
                      redis_speed_limit_enable="false", redis_tcp_limit_enable="false", proxy_protocol="false",
                      udp_proxy_protocol="false", force_proxy_protocol="false")
        if side == "soo":
            server.update(soo_allow_http_loopback="true", soo_state_database=f"/tmp/{label}/traffic.sqlite3")
        else:
            server.update(user_conn_limit=0, user_tcp_limit=0, user_speed_limit=0, node_speed_limit=0)
        raw = "".join(f"{k}={v}\n" for k, v in server.items()).encode()
        run["server_config_sha256"] = fa.sha(raw)
        proxy = dict(type=protocol, server="127.0.0.1", port=1000, name="test")
        if protocol == "vmess":
            proxy.update({"cipher": "aes-128-gcm", "network": "tcp", "alterId": 0, "global-padding": False,
                          "authenticated-length": False, "packet-encoding": ""})
            run.update(vmess_cipher="aes-128-gcm", vmess_padding=False)
        else:
            proxy.update(cipher="chacha20-ietf", protocol="auth_aes128_sha1", obfs="tls1.2_ticket_auth")
        self.data[label + "/server.conf"] = raw
        self.data[label + "/client.json"] = {"bind-address": "127.0.0.1", "allow-lan": False, "mode": "rule",
                                              "mixed-port": 2000, "proxies": [proxy], "rules": ["MATCH,test"]}

    def read(self, relative, binary=False):
        self.read_files.add(relative)
        data = self.data[relative]
        return copy.deepcopy(data) if relative.endswith("/client.json") else data


class FinalEvidenceTests(unittest.TestCase):
    def test_exact_bytes_and_scope(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory).resolve() / "status.json"
            path.write_bytes(b"{}\n")
            capture = fa.Capture(path.parent, {"status.json": fa.sha(path.read_bytes())})
            self.assertEqual(capture.read("status.json"), {})
            path.write_bytes(b"{}\r\n")
            with self.assertRaisesRegex(ValueError, "raw_digest"):
                capture.read("status.json")
        with self.assertRaisesRegex(ValueError, "duplicate_json_key"):
            fa.parse(b'{"a":0,"a":1}')
        with self.assertRaisesRegex(ValueError, "identity_roles"):
            fa.descriptors([("soo", "/tmp/soo", "1"*64)], fa.ELFS)
        identity = {"source_sha": "a"*40, "tools_source_sha": "b"*40,
                    "evidence": {m: dict.fromkeys(fa.filenames(m), "0"*64) for m in fa.MODES}}
        for key, roles in (("elf", fa.ELFS), ("tools", fa.TOOLS)):
            identity[key] = {name: {"path": "/tmp/" + name, "sha256": fa.sha(name.encode())}
                             for name in roles}
        fa.check_identity(identity)
        del identity["evidence"]["paced"]["direct/U-samples.json"]
        with self.assertRaisesRegex(ValueError, "evidence_scope:paced"):
            fa.check_identity(identity)

    def test_both_modes_controls_and_no_double_counted_idle(self):
        combined, settings = [], {}
        for mode in ("full", "paced"):
            capture = Synthetic(mode)
            rows, _, _, _ = fa.read_mode(capture, capture.identity, mode, settings)
            self.assertEqual(sum(r["label"] == "direct" and r["direction"] != "idle" for r, _ in rows), 2)
            self.assertEqual(sum(r["label"] != "direct" and r["direction"] != "idle" for r, _ in rows), 24)
            combined.extend(rows)
        pairs, comparisons, eligibility = fa.summarize(combined)
        self.assertEqual(sum(p["direction"] != "idle" for p in pairs), 24)
        self.assertEqual([x["eligible_rounds"] for x in eligibility], [[1, 2, 3]]*4)
        self.assertEqual([x["soga_samples"] for x in comparisons if x["direction"] == "idle"
                          and x["aggregation"] == "pooled_p95"], [300, 300])

    def test_scope_identity_and_order(self):
        for change, reason in (("order", "order_AB_BA_AB"), ("side", "proxy_result_identity"),
                               ("direct", "direct_scope"), ("config", "server_config_digest"),
                               ("summary", "proxy_result_identity"), ("manifest", "manifest_identity"),
                               ("status", "incomplete_status"), ("phase", "phase_order")):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, reason):
                capture = Synthetic("full")
                data = capture.data
                first = data["results.json"][0]
                if change == "order":
                    data["results.json"].reverse()
                elif change == "side":
                    first["implementation"] = "soo"
                elif change == "direct":
                    data["direct/result.json"]["implementation"] = "soo"
                elif change == "config":
                    data["vmess-1-soga/server.conf"] += b"\n"
                elif change == "summary":
                    data["vmess-1-soga/result.json"] = {}
                elif change == "manifest":
                    data["manifest.json"]["soga"] = "soo"
                elif change == "status":
                    data["status.json"]["completed"] -= 1
                else:
                    first["phases"].reverse()
                fa.read_mode(capture, capture.identity, "full", {})

    def test_resources_and_window_tampering(self):
        for reason in ("meter_roles", "server_pid_mismatch", "overlapping_windows",
                       "cross_window_process", "server_cpu_seconds", "server_rss_mean_mib"):
            capture = Synthetic("full")
            run = capture.data["results.json"][0]
            first = run["phases"][0]["resources"]
            last = run["phases"][1]["resources"]["endpoints"]
            if reason == "meter_roles":
                del capture.data["direct/U-samples.json"][0]["processes"]["load"]
            elif reason == "server_pid_mismatch":
                run["server_pid"] += 10
            elif reason == "overlapping_windows":
                last["started_monotonic"] -= 20
                last["finished_monotonic"] -= 20
            elif reason == "cross_window_process":
                last["pids"] = dict(last["pids"], server=900)
            elif reason == "server_cpu_seconds":
                first["processes"]["server"]["cpu_seconds"] = 2
            else:
                capture.data["vmess-1-soga/U-samples.json"][0]["processes"]["server"]["rss_kib"] += 32
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                fa.read_mode(capture, capture.identity, "full", {})

    def test_paced_mutations(self):
        phase = paced()
        attach_meter(phase, {"target": 1, "load": 2}, 1)
        for reason, obj, key in (("paced_missed_slots", phase, "missed_worker_slots"),
                                 ("paced_schedule", phase["block_results"]["samples"][99], "scheduled_ns"),
                                 ("paced_sample_failed", phase["new_connection_first_echo"]["samples"][0], "ok"),
                                 ("p95_ms", phase["established_connection_echo"]["service_ms"], "p95_ms"),
                                 ("paced_fixture_bounds", phase, "connections"),
                                 ("paced_payload_count", phase, "verified_bytes")):
            saved = obj[key]
            obj[key] = False if key == "ok" else saved + 1
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                fa.paced_stats(phase)
            obj[key] = saved

    def test_one_ineligible_pair_retained_and_median_ratio_distinguished(self):
        capture = Synthetic("paced")
        phase = capture.data["vmess-2-soga/result.json"]["phases"][0]
        elapsed = 30.041666667
        phase.update(elapsed_seconds=elapsed, mbps=phase["verified_bytes"]*8/elapsed/1e6,
                     measurement_tail_seconds=0.041666667, meter_elapsed_difference_seconds=31-elapsed,
                     measurement_end_unix_ns=phase["measurement_start_unix_ns"]+30041666667,
                     scheduled_window_padding_seconds=0.042666667, equal_rate_eligible=False)
        rows, _, _, _ = fa.read_mode(capture, capture.identity, "paced", {})
        for row, _ in rows:
            if row["protocol"] == "vmess" and row["direction"] == "U":
                values = (1, 4, 2) if row["implementation"] == "soga" else (2, 1, 3)
                row["server_cpu_seconds_per_gib"] = values[row["round"] - 1]
        pairs, comparisons, eligibility = fa.summarize(rows)
        self.assertEqual(eligibility[0]["eligible_rounds"], [1, 3])
        self.assertIsNone(eligibility[0]["three_pair_cpu_seconds_per_gib"])
        self.assertFalse(pairs[1]["both_equal_rate_eligible"])
        costs = next(x for x in comparisons if x["metric"] == "server_cpu_seconds_per_gib")
        self.assertEqual(costs["ratio"], 1)
        self.assertEqual(costs["median_of_pair_ratios"], 1.5)


if __name__ == "__main__":
    unittest.main()
