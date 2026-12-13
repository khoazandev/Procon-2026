"""Self-check for gatesum.py (stdlib only): python -I tools/bench/test_gatesum.py"""
import os, subprocess, sys, tempfile, time, unittest

HERE = os.path.dirname(os.path.abspath(__file__))

def row(mp, unique, daily, udons):
    return f"{mp:<16} | 32x32 | 4 | PPPT | {unique}/25 | {daily}/150 | 100.0% | {udons} | - | #1 | - | 0 | 1.0s\n"

def write(d, name, text):
    with open(os.path.join(d, name), 'w', encoding='utf-8') as f:
        f.write(text)
    time.sleep(0.02)  # distinct mtimes keep map order

def run(d):
    return subprocess.run([sys.executable, '-I', os.path.join(HERE, 'gatesum.py'), d],
                          capture_output=True, text=True).returncode

class GateSum(unittest.TestCase):
    def test_pass_when_equal(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', row('m1', 25, 150, 499))
            self.assertEqual(run(d), 0)

    def test_brand_loss_is_2(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', row('m1', 25, 149, 520))
            self.assertEqual(run(d), 2)

    def test_rerun_overrides_first_run(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', row('m1', 25, 149, 500))
            write(d, 'base-m1-r2.log', row('m1', 25, 150, 500)); write(d, 'cand-m1-r2.log', row('m1', 25, 150, 500))
            self.assertEqual(run(d), 0)

    def test_cumulative_udon_drop_is_1(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'base-m1.log', row('m1', 25, 150, 1000)); write(d, 'cand-m1.log', row('m1', 25, 150, 990))
            self.assertEqual(run(d), 1)

    def test_unfinished_map_is_ignored(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'base-m1.log', row('m1', 25, 150, 500)); write(d, 'cand-m1.log', 'still running\n')
            self.assertEqual(run(d), 0)

class Check(unittest.TestCase):
    def chk(self, d, name):
        return subprocess.run([sys.executable, '-I', os.path.join(HERE, 'gatesum.py'), '--check',
                               os.path.join(d, name), 'm1']).returncode

    def test_check_row_present_is_0(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'a.log', row('m1', 25, 150, 500))
            self.assertEqual(self.chk(d, 'a.log'), 0)

    def test_check_row_missing_or_no_file_is_1(self):
        with tempfile.TemporaryDirectory() as d:
            write(d, 'a.log', 'thread panicked\n')
            self.assertEqual(self.chk(d, 'a.log'), 1)
            self.assertEqual(self.chk(d, 'nope.log'), 1)

if __name__ == '__main__':
    unittest.main()
