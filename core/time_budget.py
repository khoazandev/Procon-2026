import time
from typing import Optional


class TimeBudgetManager:
    """
    Manages turn deadlines and network latency compensation for Procon match rounds.
    Includes Exponential Moving Average (EMA) for RTT, half-RTT clock calibration,
    and conservative safety buffers to eliminate Time Limit Exceeded (TLE) risks.
    """

    def __init__(
        self,
        server_timeout_sec: float = 2.0,
        initial_rtt_ms: float = 100.0,
        safety_buffer_ms: float = 300.0,
        alpha: float = 0.3,
    ) -> None:
        self.server_timeout_sec = float(server_timeout_sec)
        self.rtt_ms = float(initial_rtt_ms)
        self.safety_buffer_ms = float(safety_buffer_ms)
        self.alpha = float(alpha)
        self.calibrated_t0: float = 0.0
        self.day_started: bool = False

    def record_rtt_sample(self, sample_ms: float) -> float:
        """
        Updates RTT estimate using Exponential Moving Average:
        RTT_k = alpha * sample + (1 - alpha) * RTT_{k-1}
        """
        self.rtt_ms = (self.alpha * float(sample_ms)) + ((1.0 - self.alpha) * self.rtt_ms)
        return self.rtt_ms

    def start_day(
        self,
        server_start_timestamp: Optional[float] = None,
        server_start_time: Optional[float] = None,
    ) -> float:
        """
        Starts the timing window for the current day.
        Compensates for incoming transmission lag using half-RTT offset:
        calibrated_t0 = now - (rtt_ms / 2.0) / 1000.0
        """
        start = server_start_timestamp if server_start_timestamp is not None else server_start_time
        now = start if start is not None else time.perf_counter()
        half_rtt_sec = (self.rtt_ms / 2.0) / 1000.0
        self.calibrated_t0 = now - half_rtt_sec
        self.day_started = True
        return self.calibrated_t0

    def get_safe_deadline(self) -> float:
        """
        Calculates the internal cutoff time before which all submissions must complete.
        SafeDeadline = t0_calibrated + server_timeout - (safety_buffer + rtt) / 1000.0
        """
        if not self.day_started:
            self.start_day()
        total_margin_sec = (self.safety_buffer_ms + self.rtt_ms) / 1000.0
        return self.calibrated_t0 + self.server_timeout_sec - total_margin_sec

    def get_remaining_budget(self) -> float:
        """
        Returns remaining compute budget in seconds until SafeDeadline:
        remaining_budget = max(0.0, get_safe_deadline() - now)
        """
        now = time.perf_counter()
        return max(0.0, self.get_safe_deadline() - now)

    def can_run_phase_2(self, min_budget_sec: float = 0.50) -> bool:
        """
        Determines if there is sufficient headroom to trigger Phase 2 optimization.
        """
        return self.get_remaining_budget() >= min_budget_sec
