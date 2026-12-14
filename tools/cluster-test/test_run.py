"""Local unit tests for run.py (no servers needed):

    python3 -m unittest discover -s tools/cluster-test -p 'test_*.py'
"""

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run  # noqa: E402


def parse(*argv):
    return run.parse_args(list(argv))


def refused(*argv) -> str:
    err = io.StringIO()
    with contextlib.redirect_stderr(err), unittest.TestCase().assertRaises(SystemExit):
        run.parse_args(list(argv))
    return err.getvalue()


class Args(unittest.TestCase):
    def test_bundle_mode(self):
        a = parse("--servers", "10.0.0.1, 10.0.0.2,", "--ssh-key", "~/.ssh/k", "phase4")
        self.assertEqual(a.servers, ["10.0.0.1", "10.0.0.2"])
        self.assertIsNone(a.hosts)
        self.assertEqual((a.user, a.port), ("root", 8080))
        self.assertEqual(run.test_names(a), ["P8", "P6", "P4", "P2", "T13"])

    def test_bundle_mode_named_tests_and_options_after(self):
        a = parse("P2", "P6", "--servers", "h1,h2", "--ssh-key", "k", "--user", "ops", "--port", "9090",
                  "--out", "/tmp/x")
        self.assertEqual(run.test_names(a), ["P2", "P6"])
        self.assertEqual((a.user, a.port, a.out), ("ops", 9090, "/tmp/x"))

    def test_all_in_bundle_mode_leaves_out_own_process_tests(self):
        names = run.test_names(parse("--servers", "h1,h2", "--ssh-key", "k", "all"))
        self.assertNotIn("T1", names)
        self.assertNotIn("T8", names)
        self.assertIn("P4", names)

    def test_own_process_mode(self):
        a = parse("hosts.json", "T2", "phase4")
        self.assertEqual(a.hosts, "hosts.json")
        self.assertEqual(run.test_names(a), ["T2", "P8", "P6", "P4", "P2", "T13"])
        self.assertNotIn("P4", run.test_names(parse("hosts.json", "all")))

    def test_refusals(self):
        self.assertIn("--ssh-key", refused("--servers", "h1", "phase4"))
        self.assertIn("hosts.json", refused("phase4"))
        self.assertIn("unknown test", refused("--servers", "h1", "--ssh-key", "k", "P99"))
        self.assertIn("name the tests", refused("--servers", "h1", "--ssh-key", "k"))
        self.assertIn("not both", refused("hosts.json", "T1", "--servers", "h1", "--ssh-key", "k"))


class Summary(unittest.TestCase):
    def test_lines_and_file(self):
        lines = [run.summary_line("P2", True, 312.4, "12/12 queries partial;\n accepted 4500000"),
                 run.summary_line("T13", False, 2100, "AssertionError: too slow")]
        self.assertEqual(lines[0], "PASS P2 (312 s): 12/12 queries partial; accepted 4500000")
        self.assertEqual(lines[1], "FAIL T13 (2100 s): AssertionError: too slow")
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "summary.txt"
            run.write_summary(p, lines)
            self.assertEqual(p.read_text().splitlines(), lines)

    def test_loadgen_numbers(self):
        self.assertEqual(run.num("8,400,000"), 8_400_000)
        self.assertEqual(run.num("1800.4 s"), 1800.4)
        self.assertEqual(run.num(None), 0.0)

    def test_note_goes_to_the_test_log(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "P6.log"
            run.LOG = open(p, "w")
            try:
                run.note("set on kx1")
            finally:
                run.LOG.close()
                run.LOG = None
            self.assertTrue(p.read_text().rstrip().endswith("set on kx1"))
        run.note("no log open: ignored")


class Commands(unittest.TestCase):
    def test_docker_command(self):
        c = run.docker_cmd("sudo -n ", "kairox", "cassandra", "stop")
        self.assertIn("label=com.docker.compose.project=kairox", c)
        self.assertIn("label=com.docker.compose.service=cassandra", c)
        self.assertTrue(c.endswith('sudo -n docker stop "$c" >/dev/null'))

    def test_metric_prefixes_are_safe(self):
        env = run.Env({"ssh_key": "k", "user": "root", "nodes": [{"name": "kx-1.lan", "host": "h"}],
                       "password": "x", "state_dir": tempfile.mkdtemp()}, bundle=True)
        self.assertEqual(run.prefixes(env, "p2_1", env.nodes), ["p2_1_kx_1_lan"])
        self.assertEqual(env.sudo, "")
        self.assertIn("KAIROX_API_KEY=", run.loadgen_env(env))


if __name__ == "__main__":
    unittest.main()
