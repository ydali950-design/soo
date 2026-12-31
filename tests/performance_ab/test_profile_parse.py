"""Run on the Linux test machine: python3 -m unittest test_profile_parse.py."""
import io
import json
from pathlib import Path
import unittest

from profile_parse import SYSCALLS, lost_samples, parse_cpu, parse_io, validate_perf_header


class ProfileParsing(unittest.TestCase):
    def fixture(self):
        return Path(__file__).with_name("profile_parse_fixture.txt").read_text().splitlines()

    def test_scalar_short_write_vector_unknown_and_window_boundaries(self):
        calls = io.StringIO()
        result = parse_io(self.fixture(), {"server": 1001}, calls)
        self.assertTrue(result["valid"])
        self.assertEqual(set(result["counts"]["server"]), set(SYSCALLS))
        self.assertEqual(result["paired_calls"], 8)
        self.assertEqual(result["unknown_vector_request_calls"], 4)
        self.assertFalse(result["requested_length_coverage_complete"])
        self.assertEqual(result["counts"]["server"]["write"]["short_writes"], 1)
        self.assertEqual(result["counts"]["server"]["writev"]["short_writes"], 0)
        self.assertEqual(result["counts"]["server"]["recvfrom"]["negative"], [(-11, 1)])
        self.assertEqual(result["boundary_exit_without_entry"], {"server/read": 1})
        self.assertEqual(result["boundary_entry_without_exit"], {"server/read": 1})
        self.assertEqual(len(calls.getvalue().splitlines()), 8)
        rows = [json.loads(line) for line in calls.getvalue().splitlines()]
        self.assertIsNone(next(row for row in rows if row["syscall"] == "writev")["short_write"])
        self.assertIsNone(next(row for row in rows if row["syscall"] == "sendmsg")["short_write"])

    def test_pairing_uses_tid_and_rejects_interior_loss(self):
        lines = self.fixture()
        interleaved = [lines[1], lines[3].replace("1001/1002", "1001/1003"),
                       lines[4].replace("1001/1002", "1001/1003"), lines[2].replace("1.000003", "1.000006")]
        result = parse_io(interleaved, {"server": 1001})
        self.assertTrue(result["valid"])
        self.assertEqual(result["paired_calls"], 2)
        interleaved.append(lines[2].replace("1.000003", "1.000007"))
        result = parse_io(interleaved, {"server": 1001})
        self.assertFalse(result["valid"])
        self.assertEqual(result["errors"], {"interior_exit_without_entry": 1})

    def test_unparsed_and_wrong_pid_cannot_pass(self):
        self.assertFalse(parse_io(["unknown format"], {"server": 1001})["valid"])
        self.assertFalse(parse_io(self.fixture(), {"server": 999})["valid"])

    def test_lost_requires_explicit_single_count(self):
        self.assertEqual(lost_samples("# Total Lost Samples: 0\n"), 0)
        self.assertEqual(lost_samples("# Total Lost Samples: 5\n"), 5)
        for text in ("", "Total Lost Samples: 0\nTotal Lost Samples: 0"):
            with self.assertRaises(ValueError):
                lost_samples(text)

    def test_cpu_stack_and_empty_stack_are_reported(self):
        lines = [" worker 1001/1002 1.000001: cpu-clock:", "\t123 work (/synthetic/soo)",
                 " worker 1001/1002 1.000002: cpu-clock:"]
        result = parse_cpu(lines, {"server": 1001})
        self.assertTrue(result["valid"])
        self.assertEqual(result["counts"]["server"]["samples"], 2)
        self.assertEqual(result["counts"]["server"]["empty_stacks"], 1)

    def test_header_requires_four_pids_events_and_inheritance(self):
        command = ["/synthetic/perf", "record", "-p", "1001,1002,1003,1004", "-e", "cpu-clock"]
        identity = {"command": command, "pids": dict(server=1001, mihomo=1002, target=1003, load=1004), "mode": "cpu"}
        header = ("# cmdline : " + " ".join(command) + "\n"
                  "# event : name = cpu-clock, , id = { 1 }, inherit = 1, clockid = 1\n"
                  "# event : name = dummy:HG, , id = { 2 }, inherit = 1, clockid = 1\n")
        self.assertEqual(set(validate_perf_header(header, identity)), {"cpu-clock", "dummy:HG"})
        for invalid in (header.replace("inherit = 1", "inherit = 0"), header.replace("1004", "9999"),
                        header.replace("cpu-clock", "other-event")):
            with self.assertRaises(ValueError):
                validate_perf_header(invalid, identity)


if __name__ == "__main__":
    unittest.main()
