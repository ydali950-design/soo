"""Linux fixture checks. No installed client, proxy or network configuration needed."""
import errno
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import run


class MihomoReadiness(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name) / "peer 'quoted' $literal"
        self.directory.mkdir()
        self.marker = self.directory / "post-up.ready"
        self.listener = socket.socket()
        self.addCleanup(self.listener.close)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen()
        self.port = self.listener.getsockname()[1]

    def start(self):
        return run.start_mihomo("fixture", self.directory, self.directory / "client.json",
                                subprocess.DEVNULL, self.port)

    def report(self):
        return json.loads((self.directory / "mihomo-readiness.json").read_text())

    def test_real_listener_waits_for_exact_shell_marker_in_private_cwd(self):
        child = subprocess.Popen(["sh", "-c", "read -r line"], stdin=subprocess.PIPE)
        self.addCleanup(child.stdin.close)
        self.addCleanup(run.stop, child)
        contents = iter([b"", run.MIHOMO_READY[:8], b"different\n", run.MIHOMO_READY + b"suffix", None])

        def advance(_):
            # Each probe made a real TCP connection. Deliver the marker in steps.
            self.listener.settimeout(2)
            self.listener.accept()[0].close()
            content = next(contents)
            if content is None:
                self.marker.unlink()
                argv, cwd, _, _ = spawn.call_args.args
                self.assertEqual(argv, ["fixture", "-d", str(self.directory), "-f",
                                        str(self.directory / "client.json"), "-post-up", run.MIHOMO_POST_UP])
                self.assertEqual(cwd, self.directory)
                self.assertNotIn(str(cwd), argv[-1])
                subprocess.run(["sh", "-c", argv[-1]], cwd=cwd, check=True, timeout=3)
            else:
                self.marker.write_bytes(content)

        with patch.object(run, "spawn", return_value=child) as spawn, patch.object(run, "time", wraps=time) as clock:
            clock.sleep.side_effect = advance
            self.assertIs(self.start(), child)
        self.assertEqual(self.marker.read_bytes(), b"soo-test-mihomo-post-up-v1\n")
        report = self.report()
        self.assertEqual(report["stage"], "ready")
        self.assertEqual(report["pid"], child.pid)
        self.assertEqual([row["post_up"] for row in report["polls"]],
                         ["missing", "empty", "partial", "invalid", "invalid", "complete"])
        self.assertTrue(all(row["tcp_errno"] == 0 for row in report["polls"]))
        self.assertEqual(report["ready_ns"], report["polls"][-1]["alive_checked_ns"])
        self.assertLess(report["ready_ns"], report["deadline_ns"])

    def test_cannot_combine_different_polls(self):
        report = {}
        child = Mock()
        child.poll.return_value = None
        with patch.object(run.socket, "socket") as sock, patch.object(run, "time", wraps=time) as clock:
            probe = sock.return_value.__enter__.return_value
            probe.connect_ex.side_effect = [0, errno.ECONNREFUSED, 0]
            clock.sleep.side_effect = lambda _: self.marker.write_bytes(run.MIHOMO_READY)
            run.wait_mihomo(child, self.marker, self.port, report)
        self.assertEqual([(p["post_up"], p["tcp_errno"]) for p in report["polls"]],
                         [("missing", 0), ("complete", errno.ECONNREFUSED), ("complete", 0)])

    def test_stale_marker_prevents_spawn(self):
        self.marker.write_bytes(run.MIHOMO_READY)
        with patch.object(run, "spawn") as spawn:
            with self.assertRaisesRegex(RuntimeError, "stale_post_up_marker"):
                self.start()
        spawn.assert_not_called()
        self.assertEqual(self.report()["stage"], "preflight")

    def test_exiting_before_or_after_tcp_probe_prevents_workload(self):
        for stage, statuses in [("poll_before", [7]), ("poll_after", [None, 7]),
                                ("before_workload", [None, None, 7])]:
            with self.subTest(stage=stage):
                child = Mock(pid=17, returncode=7)
                child.poll.side_effect = statuses

                def launch(*_):
                    self.marker.write_bytes(run.MIHOMO_READY)
                    return child

                with patch.object(run, "spawn", side_effect=launch), patch.object(run, "stop") as stop:
                    with self.assertRaisesRegex(RuntimeError, "process_exited_before_ready"):
                        self.start()
                stop.assert_called_once_with(child)
                report = self.report()
                self.assertEqual((report["stage"], report["returncode"]), (stage, 7))
                self.assertIn("failed_ns", report)
                self.marker.unlink()

    def test_tcp_success_at_deadline_is_too_late(self):
        child = Mock()
        child.poll.return_value = None
        self.marker.write_bytes(run.MIHOMO_READY)
        report = {}
        with patch.object(run.socket, "socket") as sock, patch.object(run, "time") as clock:
            clock.monotonic_ns.return_value = 0
            probe = sock.return_value.__enter__.return_value

            def late(_):
                clock.monotonic_ns.return_value = 25_000_000_000
                return 0

            probe.connect_ex.side_effect = late
            with self.assertRaisesRegex(RuntimeError, "readiness_timeout"):
                run.wait_mihomo(child, self.marker, self.port, report)
            clock.sleep.assert_not_called()
        self.assertNotIn("ready_ns", report)
        self.assertEqual(report["deadline_ns"] - report["wait_started_ns"], 25_000_000_000)

    def test_outer_timeout_is_not_retried_or_logged_with_its_detail(self):
        child = Mock(pid=17, returncode=None)
        child.poll.return_value = None
        with patch.object(run, "spawn", return_value=child), patch.object(run, "stop") as stop, \
                patch.object(run.socket, "socket") as sock:
            probe = sock.return_value.__enter__.return_value
            probe.connect_ex.side_effect = TimeoutError("external_deadline")
            with self.assertRaisesRegex(TimeoutError, "external_deadline"):
                self.start()
        probe.connect_ex.assert_called_once()
        stop.assert_called_once_with(child)
        report = self.report()
        self.assertEqual((report["stage"], report["error_type"]), ("mixed_tcp", "TimeoutError"))
        self.assertNotIn("external_deadline", json.dumps(report))


if __name__ == "__main__":
    unittest.main()
