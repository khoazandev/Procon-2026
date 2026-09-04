import time
import pytest
from core.time_budget import TimeBudgetManager


def test_time_budget_manager_initialization_and_ema():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    assert mgr.rtt_ms == 100.0

    # Record sample of 50ms with alpha=0.3
    # New RTT = 0.3 * 50 + 0.7 * 100 = 15 + 70 = 85.0
    new_rtt = mgr.record_rtt_sample(50.0)
    assert pytest.approx(new_rtt, 0.01) == 85.0


def test_time_budget_half_rtt_and_safe_deadline():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    t0 = time.perf_counter()
    mgr.start_day()

    deadline = mgr.get_safe_deadline()
    # Half-rtt offset = 50ms (0.05s)
    # Safety buffer + RTT = 300ms + 100ms = 400ms (0.4s)
    # Expected deadline approx t0 - 0.05 + 2.0 - 0.4 = t0 + 1.55s
    assert deadline < t0 + 2.0
    assert deadline > t0 + 1.0

    # Check remaining budget
    budget = mgr.get_remaining_budget()
    assert budget > 1.4
    assert mgr.can_run_phase_2(min_budget_sec=0.50) is True


def test_time_budget_multiple_ema_updates():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, alpha=0.3)
    # sample 1: 50ms -> 0.3*50 + 0.7*100 = 85.0
    mgr.record_rtt_sample(50.0)
    # sample 2: 200ms -> 0.3*200 + 0.7*85 = 60 + 59.5 = 119.5
    rtt2 = mgr.record_rtt_sample(200.0)
    assert pytest.approx(rtt2, 0.01) == 119.5


def test_time_budget_auto_start_day():
    mgr = TimeBudgetManager(server_timeout_sec=2.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    assert not mgr.day_started
    deadline = mgr.get_safe_deadline()
    assert mgr.day_started
    assert deadline > 0.0


def test_time_budget_custom_timestamp_and_exhaustion():
    mgr = TimeBudgetManager(server_timeout_sec=1.0, initial_rtt_ms=100.0, safety_buffer_ms=300.0)
    # Calibrate with a timestamp far in the past
    mgr.start_day(server_start_timestamp=time.perf_counter() - 10.0)
    assert mgr.get_remaining_budget() == 0.0
    assert mgr.can_run_phase_2(min_budget_sec=0.50) is False
