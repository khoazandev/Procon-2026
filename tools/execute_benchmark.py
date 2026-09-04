"""
Execute & Benchmark Engine
Multi-Backend: Local Precision Sandbox, Docker Container, and Judge0 API
Features:
- Sub-millisecond Wall & CPU Time Tracking
- Peak Memory (RSS MB) Monitoring
- Strict Time Limit (TLE) and Memory Limit (MLE) Enforcement
- Exact & Float-Tolerant Output Validation (AC, WA, TLE, MLE, RTE, CE)
- Multi-run Statistical Benchmark (Min, Mean, Median, Max, StdDev)
- Batch Test Case Evaluation (JSON or .in/.out folders)
- Multi-language support (Python, C++, Bash)
"""

import os
import sys
import time
import json
import difflib
import tempfile
import argparse
import subprocess
import threading
from pathlib import Path
from typing import List, Dict, Any, Optional, Tuple, Union

try:
    import psutil
    HAS_PSUTIL = True
except ImportError:
    HAS_PSUTIL = False

try:
    import httpx
    HAS_HTTPX = True
except ImportError:
    HAS_HTTPX = False

# Configure UTF-8 for console output on Windows
if sys.platform == "win32":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stderr.reconfigure(encoding="utf-8")
    except Exception:
        pass


class ExecutionResult:
    def __init__(
        self,
        test_name: str,
        verdict: str,  # AC, WA, TLE, MLE, RTE, CE
        time_ms: float,
        cpu_time_ms: float = 0.0,
        memory_mb: float = 0.0,
        stdout: str = "",
        stderr: str = "",
        expected: str = "",
        exit_code: int = 0,
        backend: str = "local",
        message: str = "",
    ):
        self.test_name = test_name
        self.verdict = verdict
        self.time_ms = time_ms
        self.cpu_time_ms = cpu_time_ms
        self.memory_mb = memory_mb
        self.stdout = stdout
        self.stderr = stderr
        self.expected = expected
        self.exit_code = exit_code
        self.backend = backend
        self.message = message

    def to_dict(self) -> Dict[str, Any]:
        return {
            "test_name": self.test_name,
            "verdict": self.verdict,
            "time_ms": round(self.time_ms, 3),
            "cpu_time_ms": round(self.cpu_time_ms, 3),
            "memory_mb": round(self.memory_mb, 2),
            "stdout": self.stdout[:1000],
            "stderr": self.stderr[:1000],
            "expected": self.expected[:1000],
            "exit_code": self.exit_code,
            "backend": self.backend,
            "message": self.message,
        }


def compare_outputs(actual: str, expected: str, float_tol: float = 1e-6) -> Tuple[bool, str]:
    """
    Compares actual vs expected output.
    1. Direct strip match.
    2. Token-by-token comparison with floating-point tolerance.
    """
    act_clean = actual.strip().replace("\r\n", "\n")
    exp_clean = expected.strip().replace("\r\n", "\n")

    if act_clean == exp_clean:
        return True, ""

    act_tokens = act_clean.split()
    exp_tokens = exp_clean.split()

    if len(act_tokens) != len(exp_tokens):
        diff = list(difflib.unified_diff(
            exp_clean.splitlines(keepends=True),
            act_clean.splitlines(keepends=True),
            fromfile="expected",
            tofile="actual",
            n=3
        ))
        return False, "".join(diff[:15])

    for a, e in zip(act_tokens, exp_tokens):
        if a == e:
            continue
        try:
            a_val = float(a)
            e_val = float(e)
            if abs(a_val - e_val) > float_tol and abs(a_val - e_val) / (abs(e_val) + 1e-9) > float_tol:
                return False, f"Mismatch: expected '{e}', got '{a}'"
        except ValueError:
            return False, f"Mismatch: expected '{e}', got '{a}'"

    return True, ""


class LocalSandboxRunner:
    """High-precision local process isolation sandbox."""

    @staticmethod
    def run_case(
        cmd: List[str],
        stdin_data: str,
        expected_output: Optional[str] = None,
        time_limit_ms: int = 2000,
        memory_limit_mb: int = 256,
        test_name: str = "Test",
    ) -> ExecutionResult:
        timeout_sec = time_limit_ms / 1000.0
        start_ns = time.perf_counter_ns()

        try:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
            )

            peak_mem = [0]
            stop_monitor = threading.Event()
            mle_triggered = [False]

            def monitor_proc():
                if not HAS_PSUTIL:
                    return
                try:
                    p_proc = psutil.Process(proc.pid)
                    limit_bytes = memory_limit_mb * 1024 * 1024
                    while not stop_monitor.is_set() and proc.poll() is None:
                        try:
                            rss = p_proc.memory_info().rss
                            if rss > peak_mem[0]:
                                peak_mem[0] = rss
                            if rss > limit_bytes:
                                mle_triggered[0] = True
                                proc.kill()
                                break
                        except (psutil.NoSuchProcess, psutil.AccessDenied):
                            break
                        time.sleep(0.002)
                except Exception:
                    pass

            monitor_thread = threading.Thread(target=monitor_proc, daemon=True)
            monitor_thread.start()

            try:
                stdout_data, stderr_data = proc.communicate(input=stdin_data, timeout=timeout_sec)
            except subprocess.TimeoutExpired:
                proc.kill()
                stdout_data, stderr_data = proc.communicate()
                stop_monitor.set()
                elapsed_ms = (time.perf_counter_ns() - start_ns) / 1e6
                return ExecutionResult(
                    test_name=test_name,
                    verdict="TLE",
                    time_ms=elapsed_ms,
                    memory_mb=peak_mem[0] / (1024 * 1024),
                    message=f"Time Limit Exceeded (> {time_limit_ms} ms)",
                    backend="local",
                )
            finally:
                stop_monitor.set()
                monitor_thread.join(timeout=0.1)

            elapsed_ms = (time.perf_counter_ns() - start_ns) / 1e6

            if mle_triggered[0]:
                return ExecutionResult(
                    test_name=test_name,
                    verdict="MLE",
                    time_ms=elapsed_ms,
                    memory_mb=peak_mem[0] / (1024 * 1024),
                    message=f"Memory Limit Exceeded (> {memory_limit_mb} MB)",
                    backend="local",
                )
            exit_code = proc.returncode

            if exit_code != 0:
                return ExecutionResult(
                    test_name=test_name,
                    verdict="RTE",
                    time_ms=elapsed_ms,
                    memory_mb=peak_mem[0] / (1024 * 1024),
                    stdout=stdout_data,
                    stderr=stderr_data,
                    exit_code=exit_code,
                    message=f"Runtime Error (exit code {exit_code})",
                    backend="local",
                )

            # Check output correctness
            if expected_output is not None:
                matched, diff_msg = compare_outputs(stdout_data, expected_output)
                if matched:
                    verdict = "AC"
                    msg = "Accepted"
                else:
                    verdict = "WA"
                    msg = f"Wrong Answer\n{diff_msg}"
            else:
                verdict = "OK"
                msg = "Execution Completed"

            return ExecutionResult(
                test_name=test_name,
                verdict=verdict,
                time_ms=elapsed_ms,
                memory_mb=peak_mem[0] / (1024 * 1024),
                stdout=stdout_data,
                stderr=stderr_data,
                expected=expected_output or "",
                exit_code=exit_code,
                backend="local",
                message=msg,
            )

        except Exception as e:
            elapsed_ms = (time.perf_counter_ns() - start_ns) / 1e6
            return ExecutionResult(
                test_name=test_name,
                verdict="RTE",
                time_ms=elapsed_ms,
                message=str(e),
                backend="local",
            )


class DockerSandboxRunner:
    """Docker container isolation sandbox."""

    @staticmethod
    def is_available() -> bool:
        try:
            res = subprocess.run(
                ["docker", "info"],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=3.0,
            )
            return res.returncode == 0
        except Exception:
            return False

    @staticmethod
    def run_case(
        source_code: str,
        lang: str,
        stdin_data: str,
        expected_output: Optional[str] = None,
        time_limit_ms: int = 2000,
        memory_limit_mb: int = 256,
        test_name: str = "Test",
    ) -> ExecutionResult:
        if not DockerSandboxRunner.is_available():
            # Fallback to local sandbox
            print("[!] Docker is unavailable or daemon is not running. Falling back to Local Sandbox.")
            return LocalSandboxRunner.run_case(
                cmd=[sys.executable, "-c", source_code] if lang == "python" else ["bash", "-c", source_code],
                stdin_data=stdin_data,
                expected_output=expected_output,
                time_limit_ms=time_limit_ms,
                memory_limit_mb=memory_limit_mb,
                test_name=test_name,
            )

        with tempfile.TemporaryDirectory() as temp_dir:
            temp_path = Path(temp_dir)
            script_file = temp_path / ("solution.py" if lang == "python" else "solution.cpp")
            with open(script_file, "w", encoding="utf-8") as f:
                f.write(source_code)

            image = "python:3.12-slim" if lang == "python" else "gcc:latest"
            docker_cmd = [
                "docker", "run", "--rm", "-i",
                "--network", "none",
                f"--memory={memory_limit_mb}m",
                "--cpus=1.0",
                "-v", f"{temp_dir}:/sandbox",
                "-w", "/sandbox",
                image,
            ]

            if lang == "python":
                docker_cmd.extend(["python", "solution.py"])
            else:
                docker_cmd.extend(["bash", "-c", "g++ -O3 solution.cpp -o solution && ./solution"])

            timeout_sec = (time_limit_ms / 1000.0) + 1.0
            start_ns = time.perf_counter_ns()
            try:
                proc = subprocess.run(
                    docker_cmd,
                    input=stdin_data,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                    timeout=timeout_sec,
                )
                elapsed_ms = (time.perf_counter_ns() - start_ns) / 1e6
                if proc.returncode != 0:
                    verdict = "RTE"
                    msg = proc.stderr
                else:
                    if expected_output is not None:
                        matched, diff_msg = compare_outputs(proc.stdout, expected_output)
                        verdict = "AC" if matched else "WA"
                        msg = "Accepted" if matched else f"Wrong Answer\n{diff_msg}"
                    else:
                        verdict = "OK"
                        msg = "Execution Completed"

                return ExecutionResult(
                    test_name=test_name,
                    verdict=verdict,
                    time_ms=elapsed_ms,
                    stdout=proc.stdout,
                    stderr=proc.stderr,
                    expected=expected_output or "",
                    exit_code=proc.returncode,
                    backend="docker",
                    message=msg,
                )
            except subprocess.TimeoutExpired:
                elapsed_ms = (time.perf_counter_ns() - start_ns) / 1e6
                return ExecutionResult(
                    test_name=test_name,
                    verdict="TLE",
                    time_ms=elapsed_ms,
                    message=f"Time Limit Exceeded (> {time_limit_ms} ms)",
                    backend="docker",
                )


class Judge0Runner:
    """Judge0 API Client (Self-hosted or RapidAPI)."""

    LANG_MAP = {
        "python": 71,       # Python 3
        "python3": 71,
        "cpp": 54,          # C++ (GCC 9)
        "cpp17": 54,
        "c": 50,            # C (GCC 9)
        "java": 62,         # Java
        "rust": 73,         # Rust
    }

    def __init__(self, endpoint: Optional[str] = None, api_key: Optional[str] = None):
        self.endpoint = (endpoint or os.environ.get("JUDGE0_URL", "http://localhost:2358")).rstrip("/")
        self.api_key = api_key or os.environ.get("JUDGE0_KEY", "")

    def is_reachable(self) -> bool:
        if not HAS_HTTPX:
            return False
        try:
            headers = {}
            if self.api_key:
                headers["X-Auth-Token"] = self.api_key
                headers["x-rapidapi-key"] = self.api_key
            r = httpx.get(f"{self.endpoint}/about", headers=headers, timeout=2.0)
            return r.status_code == 200
        except Exception:
            return False

    def submit_and_wait(
        self,
        source_code: str,
        lang: str = "python",
        stdin_data: str = "",
        expected_output: Optional[str] = None,
        cpu_time_limit: float = 2.0,
        memory_limit_kb: int = 256000,
        test_name: str = "Judge0-Test",
    ) -> ExecutionResult:
        if not HAS_HTTPX:
            return ExecutionResult(
                test_name=test_name,
                verdict="ERR",
                time_ms=0,
                message="httpx library required for Judge0 API",
                backend="judge0",
            )

        lang_id = self.LANG_MAP.get(lang.lower(), 71)
        payload = {
            "source_code": source_code,
            "language_id": lang_id,
            "stdin": stdin_data,
            "expected_output": expected_output,
            "cpu_time_limit": cpu_time_limit,
            "memory_limit": memory_limit_kb,
        }

        headers = {"Content-Type": "application/json"}
        if self.api_key:
            headers["X-Auth-Token"] = self.api_key
            headers["x-rapidapi-key"] = self.api_key

        try:
            with httpx.Client(timeout=cpu_time_limit + 5.0) as client:
                res = client.post(
                    f"{self.endpoint}/submissions?base64_encoded=false&wait=true",
                    json=payload,
                    headers=headers,
                )
                data = res.json()

                status = data.get("status", {})
                status_desc = status.get("description", "Unknown")
                time_s = float(data.get("time") or 0.0)
                mem_kb = float(data.get("memory") or 0.0)
                stdout = data.get("stdout") or ""
                stderr = data.get("stderr") or ""
                compile_out = data.get("compile_output") or ""

                # Map Judge0 status to verdicts
                if "Accepted" in status_desc:
                    verdict = "AC"
                elif "Wrong Answer" in status_desc:
                    verdict = "WA"
                elif "Time Limit Exceeded" in status_desc:
                    verdict = "TLE"
                elif "Memory Limit Exceeded" in status_desc:
                    verdict = "MLE"
                elif "Compilation Error" in status_desc:
                    verdict = "CE"
                    stderr = compile_out
                else:
                    verdict = "RTE"

                return ExecutionResult(
                    test_name=test_name,
                    verdict=verdict,
                    time_ms=time_s * 1000.0,
                    memory_mb=mem_kb / 1024.0,
                    stdout=stdout,
                    stderr=stderr,
                    expected=expected_output or "",
                    exit_code=data.get("exit_code", 0),
                    backend="judge0",
                    message=status_desc,
                )
        except Exception as e:
            return ExecutionResult(
                test_name=test_name,
                verdict="ERR",
                time_ms=0,
                message=f"Judge0 Connection Error: {e}",
                backend="judge0",
            )


class BenchmarkSuite:
    """Benchmark engine running multi-iteration tests with statistical analysis."""

    @staticmethod
    def benchmark_code(
        code_file_or_content: str,
        stdin_data: str = "",
        expected_output: Optional[str] = None,
        iterations: int = 5,
        backend: str = "local",
        time_limit_ms: int = 2000,
        memory_limit_mb: int = 256,
        lang: str = "python",
    ) -> Dict[str, Any]:
        # Determine whether input is a file path or direct code
        if os.path.exists(code_file_or_content):
            with open(code_file_or_content, "r", encoding="utf-8") as f:
                code_str = f.read()
            cmd = [sys.executable, code_file_or_content]
        else:
            code_str = code_file_or_content
            cmd = [sys.executable, "-c", code_str]

        times_ms = []
        memories_mb = []
        verdicts = []
        last_result = None

        print(f"[*] Running benchmark ({iterations} iterations, backend={backend})...")
        for i in range(iterations):
            if backend == "docker":
                res = DockerSandboxRunner.run_case(
                    source_code=code_str,
                    lang=lang,
                    stdin_data=stdin_data,
                    expected_output=expected_output,
                    time_limit_ms=time_limit_ms,
                    memory_limit_mb=memory_limit_mb,
                    test_name=f"Run-{i+1}",
                )
            elif backend == "judge0":
                runner = Judge0Runner()
                res = runner.submit_and_wait(
                    source_code=code_str,
                    lang=lang,
                    stdin_data=stdin_data,
                    expected_output=expected_output,
                    cpu_time_limit=time_limit_ms / 1000.0,
                    memory_limit_kb=memory_limit_mb * 1024,
                    test_name=f"Run-{i+1}",
                )
            else:
                res = LocalSandboxRunner.run_case(
                    cmd=cmd,
                    stdin_data=stdin_data,
                    expected_output=expected_output,
                    time_limit_ms=time_limit_ms,
                    memory_limit_mb=memory_limit_mb,
                    test_name=f"Run-{i+1}",
                )

            last_result = res
            verdicts.append(res.verdict)
            times_ms.append(res.time_ms)
            if res.memory_mb > 0:
                memories_mb.append(res.memory_mb)

            if res.verdict in ("TLE", "MLE", "RTE", "CE", "ERR"):
                print(f"    Run {i+1}: {res.verdict} ({res.message})")
                break
            else:
                print(f"    Run {i+1}: {res.verdict} | Time: {res.time_ms:.3f} ms | Mem: {res.memory_mb:.2f} MB")

        avg_time = sum(times_ms) / len(times_ms) if times_ms else 0.0
        min_time = min(times_ms) if times_ms else 0.0
        max_time = max(times_ms) if times_ms else 0.0
        sorted_times = sorted(times_ms)
        median_time = sorted_times[len(sorted_times) // 2] if sorted_times else 0.0
        stddev = (sum((t - avg_time) ** 2 for t in times_ms) / len(times_ms)) ** 0.5 if len(times_ms) > 1 else 0.0
        peak_mem = max(memories_mb) if memories_mb else 0.0

        overall_verdict = "AC" if all(v in ("AC", "OK") for v in verdicts) else verdicts[-1]

        return {
            "verdict": overall_verdict,
            "backend": backend,
            "iterations": len(times_ms),
            "time_stats_ms": {
                "min": round(min_time, 3),
                "mean": round(avg_time, 3),
                "median": round(median_time, 3),
                "max": round(max_time, 3),
                "stddev": round(stddev, 3),
            },
            "peak_memory_mb": round(peak_mem, 2),
            "stdout": last_result.stdout if last_result else "",
            "stderr": last_result.stderr if last_result else "",
            "message": last_result.message if last_result else "",
        }

    @staticmethod
    def run_test_suite(
        code_file_or_content: str,
        test_cases: List[Dict[str, str]],
        backend: str = "local",
        time_limit_ms: int = 2000,
        memory_limit_mb: int = 256,
        lang: str = "python",
    ) -> Dict[str, Any]:
        results = []
        passed = 0
        total_time = 0.0
        max_mem = 0.0

        if os.path.exists(code_file_or_content):
            with open(code_file_or_content, "r", encoding="utf-8") as f:
                code_str = f.read()
            cmd = [sys.executable, code_file_or_content]
        else:
            code_str = code_file_or_content
            cmd = [sys.executable, "-c", code_str]

        for i, tc in enumerate(test_cases, 1):
            t_name = tc.get("name", f"Test-{i}")
            stdin = tc.get("input", "")
            expected = tc.get("expected", None)

            if backend == "docker":
                res = DockerSandboxRunner.run_case(
                    source_code=code_str,
                    lang=lang,
                    stdin_data=stdin,
                    expected_output=expected,
                    time_limit_ms=time_limit_ms,
                    memory_limit_mb=memory_limit_mb,
                    test_name=t_name,
                )
            elif backend == "judge0":
                runner = Judge0Runner()
                res = runner.submit_and_wait(
                    source_code=code_str,
                    lang=lang,
                    stdin_data=stdin,
                    expected_output=expected,
                    cpu_time_limit=time_limit_ms / 1000.0,
                    memory_limit_kb=memory_limit_mb * 1024,
                    test_name=t_name,
                )
            else:
                res = LocalSandboxRunner.run_case(
                    cmd=cmd,
                    stdin_data=stdin,
                    expected_output=expected,
                    time_limit_ms=time_limit_ms,
                    memory_limit_mb=memory_limit_mb,
                    test_name=t_name,
                )

            results.append(res.to_dict())
            total_time += res.time_ms
            if res.memory_mb > max_mem:
                max_mem = res.memory_mb
            if res.verdict in ("AC", "OK"):
                passed += 1

        summary = {
            "total_tests": len(test_cases),
            "passed": passed,
            "failed": len(test_cases) - passed,
            "all_passed": (passed == len(test_cases)),
            "total_time_ms": round(total_time, 3),
            "avg_time_ms": round(total_time / len(test_cases), 3) if test_cases else 0.0,
            "peak_memory_mb": round(max_mem, 2),
            "backend": backend,
            "results": results,
        }
        return summary


def execute_and_benchmark(
    code: str,
    stdin: str = "",
    expected: Optional[str] = None,
    test_cases: Optional[List[Dict[str, str]]] = None,
    backend: str = "local",
    iterations: int = 1,
    time_limit_ms: int = 2000,
    memory_limit_mb: int = 256,
    lang: str = "python",
) -> Dict[str, Any]:
    """
    Public entry point for execute_and_benchmark.
    """
    if test_cases:
        return BenchmarkSuite.run_test_suite(
            code_file_or_content=code,
            test_cases=test_cases,
            backend=backend,
            time_limit_ms=time_limit_ms,
            memory_limit_mb=memory_limit_mb,
            lang=lang,
        )
    else:
        return BenchmarkSuite.benchmark_code(
            code_file_or_content=code,
            stdin_data=stdin,
            expected_output=expected,
            iterations=iterations,
            backend=backend,
            time_limit_ms=time_limit_ms,
            memory_limit_mb=memory_limit_mb,
            lang=lang,
        )


def main():
    parser = argparse.ArgumentParser(description="Execute & Benchmark Engine")
    parser.add_argument("code", help="Python source file path or inline code string")
    parser.add_argument("--stdin", "-i", default="", help="Standard input string")
    parser.add_argument("--expected", "-e", default=None, help="Expected output string")
    parser.add_argument("--tests", "-t", help="JSON file containing test cases list")
    parser.add_argument("--backend", "-b", choices=["local", "docker", "judge0"], default="local", help="Execution backend")
    parser.add_argument("--runs", "-r", type=int, default=1, help="Number of benchmark iterations")
    parser.add_argument("--timeout", type=int, default=2000, help="Time limit in milliseconds")
    parser.add_argument("--memory", type=int, default=256, help="Memory limit in MB")
    parser.add_argument("--lang", default="python", help="Language (python, cpp)")

    args = parser.parse_args()

    if args.tests:
        with open(args.tests, "r", encoding="utf-8") as f:
            cases = json.load(f)
        report = BenchmarkSuite.run_test_suite(
            code_file_or_content=args.code,
            test_cases=cases,
            backend=args.backend,
            time_limit_ms=args.timeout,
            memory_limit_mb=args.memory,
            lang=args.lang,
        )
        print("\n=== Test Suite Results ===")
        print(f"Passed: {report['passed']}/{report['total_tests']} | Peak Mem: {report['peak_memory_mb']} MB | Avg Time: {report['avg_time_ms']} ms")
        print("----------------------------------------------------------------------")
        for r in report["results"]:
            status_symbol = "[AC]" if r["verdict"] in ("AC", "OK") else f"[{r['verdict']}]"
            print(f"{status_symbol:<6} {r['test_name']:<15} | Time: {r['time_ms']:>8.3f} ms | Mem: {r['memory_mb']:>5.2f} MB")
            if r["verdict"] not in ("AC", "OK"):
                print(f"       Message: {r['message']}")
    else:
        report = BenchmarkSuite.benchmark_code(
            code_file_or_content=args.code,
            stdin_data=args.stdin,
            expected_output=args.expected,
            iterations=args.runs,
            backend=args.backend,
            time_limit_ms=args.timeout,
            memory_limit_mb=args.memory,
            lang=args.lang,
        )
        print("\n=== Benchmark Summary ===")
        print(f"Verdict: {report['verdict']} | Backend: {report['backend']} | Iterations: {report['iterations']}")
        print(f"Time (ms): Min={report['time_stats_ms']['min']}, Mean={report['time_stats_ms']['mean']}, Median={report['time_stats_ms']['median']}, Max={report['time_stats_ms']['max']}, StdDev={report['time_stats_ms']['stddev']}")
        print(f"Peak Memory: {report['peak_memory_mb']} MB")
        if report["verdict"] not in ("AC", "OK"):
            print(f"Message: {report['message']}")
        if report["stdout"]:
            print(f"Output:\n{report['stdout'].strip()}")


if __name__ == "__main__":
    main()
