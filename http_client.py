"""
Production HTTP REST Client Bridge for Procon-2026 HEXUDON Official Match Servers.
Connects over HTTP/REST LAN to fetch match states, computes actions with AdaptiveLiveTournamentSolver,
and posts validated action plans with auto-retry and latency monitoring.
"""
import time
import json
from dataclasses import dataclass
from typing import Optional, Dict, Any, Union, List
import httpx
from client import ProconClient
from core.match_cache import MatchStateCache

@dataclass
class MatchConnectionConfig:
    server_url: str = "http://127.0.0.1:8080"
    token: str = "your_team_token"
    match_id: int = 1
    timeout_sec: float = 2.0
    retry_attempts: int = 3

class ProconHTTPClient:
    def __init__(
        self,
        config: MatchConnectionConfig | None = None,
        procon_client: Optional[ProconClient] = None,
        cache_dir: str = ".cache",
    ):
        self.config = config or MatchConnectionConfig()
        self.headers = {
            "Authorization": f"Bearer {self.config.token}",
            "Content-Type": "application/json",
            "User-Agent": "Procon2026-Hexudon-ChampionClient/1.0",
        }
        self.procon_client = procon_client or ProconClient(
            server_timeout_sec=self.config.timeout_sec,
            cache_dir=cache_dir,
        )
        self.cache = self.procon_client.cache
        self.daily_logical_submissions: Dict[int, int] = {}
        self.session = httpx.Client(timeout=self.config.timeout_sec)

    def close(self):
        """Closes persistent HTTP session."""
        if hasattr(self, "session") and self.session is not None:
            self.session.close()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc_val, exc_tb):
        self.close()

    def fetch_match_info(self) -> dict:
        """Fetches initial match configuration from server."""
        url = f"{self.config.server_url}/matches/{self.config.match_id}"
        resp = self.session.get(url, headers=self.headers)
        resp.raise_for_status()
        return resp.json()

    def declare_agents(self, roles_payload: list) -> dict:
        """Submits pre-match agent role declaration to official server."""
        url = f"{self.config.server_url}/matches/{self.config.match_id}/agents"
        payload = {"agents": roles_payload}
        resp = self.session.post(url, headers=self.headers, json=payload)
        resp.raise_for_status()
        return resp.json()

    def submit_day_action(
        self,
        day: int,
        actions_payload: Union[dict, str],
        max_retries: Optional[int] = None,
        timeout_sec: Optional[float] = None,
    ) -> dict:
        """
        Submits today's action plan to official server with transport retries.
        Strictly enforces the rule of at most 2 successful logical submissions per day.
        Transport-level network retries do NOT consume the logical overwrite quota.
        """
        if self.daily_logical_submissions.get(day, 0) >= 2:
            return {
                "status": "BLOCKED",
                "error": f"Daily logical submission quota (2) reached for day {day}",
            }

        url = f"{self.config.server_url}/matches/{self.config.match_id}/action"

        if isinstance(actions_payload, str):
            try:
                parsed = json.loads(actions_payload)
                actions = parsed.get("actions", parsed)
            except Exception:
                actions = actions_payload
        elif isinstance(actions_payload, dict) and "actions" in actions_payload:
            actions = actions_payload["actions"]
        else:
            actions = actions_payload

        payload = {
            "day": day,
            "actions": actions,
        }

        retries = max_retries if max_retries is not None else self.config.retry_attempts
        effective_timeout = timeout_sec if timeout_sec is not None else self.config.timeout_sec
        last_error = None

        for attempt in range(1, retries + 1):
            try:
                t0 = time.perf_counter()
                resp = self.session.post(
                    url, headers=self.headers, json=payload, timeout=effective_timeout
                )
                resp.raise_for_status()
                latency_ms = (time.perf_counter() - t0) * 1000.0
                try:
                    resp_data = resp.json()
                except Exception:
                    resp_data = {"status": "ok"}

                # Successful 200 OK logical submission
                self.daily_logical_submissions[day] = (
                    self.daily_logical_submissions.get(day, 0) + 1
                )

                # Record RTT sample into TimeBudgetManager
                self.procon_client.time_budget.record_rtt_sample(latency_ms)

                return {
                    "status": "SUCCESS",
                    "latency_ms": latency_ms,
                    "data": resp_data,
                    "attempt": attempt,
                }
            except Exception as e:
                last_error = str(e)
                if attempt == retries:
                    return {"status": "ERROR", "error": last_error, "attempt": attempt}
                time.sleep(0.05 * (attempt ** 1.2))

        return {"status": "ERROR", "error": last_error, "attempt": retries}

    def submit_day_action_safety_lock(
        self,
        day: int,
        plan1_json: str,
        max_retry_budget_ms: float = 200.0,
    ) -> dict:
        """
        Dispatches Phase 1 Safety Lock with mathematically clamped socket retries (<= 200.0 ms).
        Dynamic socket clamping: attempt_timeout = min(0.08, remaining_ms / 1000.0).
        Early abort guard: stops if remaining_ms < 40.0 ms.
        Linear micro-sleep: 10 ms (no exponential backoff).
        """
        if self.daily_logical_submissions.get(day, 0) >= 2:
            return {"status": "BLOCKED", "error": f"Daily quota reached for day {day}"}

        url = f"{self.config.server_url}/matches/{self.config.match_id}/action"
        try:
            parsed = json.loads(plan1_json)
            actions = parsed.get("actions", parsed)
        except Exception:
            actions = plan1_json

        payload = {"day": day, "actions": actions}
        t_start = time.perf_counter()
        attempt = 0
        last_error = None

        while True:
            elapsed_ms = (time.perf_counter() - t_start) * 1000.0
            remaining_ms = max_retry_budget_ms - elapsed_ms
            if remaining_ms < 40.0:
                break

            attempt += 1
            attempt_timeout_sec = min(0.08, remaining_ms / 1000.0)

            try:
                t0 = time.perf_counter()
                resp = self.session.post(
                    url, headers=self.headers, json=payload, timeout=attempt_timeout_sec
                )
                resp.raise_for_status()
                latency_ms = (time.perf_counter() - t0) * 1000.0
                try:
                    resp_data = resp.json()
                except Exception:
                    resp_data = {"status": "ok"}

                self.daily_logical_submissions[day] = (
                    self.daily_logical_submissions.get(day, 0) + 1
                )
                self.procon_client.time_budget.record_rtt_sample(latency_ms)

                return {
                    "status": "SUCCESS",
                    "latency_ms": latency_ms,
                    "data": resp_data,
                    "attempt": attempt,
                }
            except Exception as e:
                last_error = str(e)
                time.sleep(0.01)

        return {
            "status": "ERROR",
            "error": last_error or "Safety Lock retry budget exceeded",
            "attempt": attempt,
        }


    def play_turn_two_phase(self, day: int, match_state: Optional[dict] = None) -> dict:
        """
        Executes a turn using the sequential Two-Step Egress pipeline:
        Stage 1: State ingestion & instant Phase 1 plan computation (< 50ms)
                 with fallback to generate_emergency_fallback_plan().
        Stage 2: Instant Safety Lock dispatch with dynamic socket timeout clamping (<= 200ms).
        Stage 3: Phase 2 Anytime Local Search execution during remaining match window.
        Stage 4: Single Overwrite (or Emergency Rescue) dispatch immediately after Phase 2.
        """
        # Stage 1: Snapshot state to MatchStateCache & ingest payload
        state_payload = match_state or self.procon_client.latest_payload
        if state_payload is None and self.procon_client.engine is None:
            try:
                state_payload = self.fetch_match_info()
            except Exception:
                state_payload = None

        if state_payload is not None:
            self.cache.save_state(self.config.match_id, day, state_payload)
            if self.procon_client.engine is None and "terrain_grid" in state_payload:
                self.procon_client.load_from_server_json(state_payload)
        else:
            self.cache.save_state(self.config.match_id, day, {"day": day, "match_id": self.config.match_id})

        improved_plan = None
        try:
            plan1_json, base_plan, meta1 = self.procon_client.compute_phase_1()
        except Exception:
            plan1_json, base_plan = self.procon_client.generate_emergency_fallback_plan()
            meta1 = {"phase_1_latency_ms": 0.0, "day": day, "fallback": True}

        # Stage 2: Time-Bounded Safety Lock Dispatch (<= 200ms)
        plan1_res = self.submit_day_action_safety_lock(day, plan1_json, max_retry_budget_ms=200.0)

        # Stage 3: Phase 2 Anytime Local Search Execution
        remaining_budget = self.procon_client.time_budget.get_remaining_budget()
        plan2_json = None
        meta2 = {}
        if remaining_budget >= 0.15:
            plan2_json, improved_plan, meta2 = self.procon_client.compute_phase_2(
                base_plan=base_plan,
                time_budget_sec=remaining_budget,
                min_budget_sec=0.15,
            )

        # Stage 4: Single Overwrite / Emergency Rescue Dispatch immediately upon Phase 2 completion
        plan2_res = None
        is_rescue = False
        safety_buffer_sec = self.procon_client.time_budget.safety_buffer_ms / 1000.0

        if self.daily_logical_submissions.get(day, 0) > 0:
            # Case A: Safety lock succeeded, submit overwrite if improved
            if plan2_json is not None and self.daily_logical_submissions[day] < 2:
                plan2_res = self.submit_day_action(
                    day, plan2_json, max_retries=self.config.retry_attempts, timeout_sec=safety_buffer_sec
                )
        else:
            # Case B: Stage 2 failed completely -> Emergency Rescue Mode!
            is_rescue = True
            target_payload = plan2_json if plan2_json is not None else plan1_json
            plan2_res = self.submit_day_action(
                day, target_payload, max_retries=self.config.retry_attempts, timeout_sec=safety_buffer_sec
            )

        overall_status = "SUCCESS" if (
            plan1_res.get("status") == "SUCCESS" or (plan2_res and plan2_res.get("status") == "SUCCESS")
        ) else "ERROR"

        committed_plan: Union[Dict[int, Any], str, None] = None
        if plan2_res and plan2_res.get("status") == "SUCCESS" and (improved_plan or plan2_json):
            committed_plan = improved_plan if improved_plan else plan2_json
        elif overall_status == "SUCCESS":
            committed_plan = base_plan if base_plan else plan1_json

        return {
            "status": overall_status,
            "day": day,
            "logical_submissions": self.daily_logical_submissions.get(day, 0),
            "plan1_result": plan1_res,
            "plan2_result": plan2_res,
            "is_rescue": is_rescue,
            "committed_plan": committed_plan,
            "meta": {**meta1, **meta2},
        }

    def play_live_match(self) -> Dict[str, Any]:
        """Full automated multi-day live match execution loop."""
        print(f"📡 Connecting to Procon Server at {self.config.server_url} (Match ID: {self.config.match_id})...")
        match_info = self.fetch_match_info()
        print("✅ Match configuration received successfully!")

        roles_declared = []
        if "terrain_grid" in match_info and "agents" in match_info:
            roles_declared = self.procon_client.declare_initial_agent_roles(match_info)
            try:
                self.declare_agents(roles_declared)
            except Exception:
                pass
            self.procon_client.load_from_server_json(match_info)

        match_days = int(
            match_info.get(
                "match_days",
                self.procon_client.engine.match_days if self.procon_client.engine else 1,
            )
        )
        daily_results: List[Dict[str, Any]] = []

        for day in range(1, match_days + 1):
            day_state = match_info if day == 1 else None
            if day > 1:
                try:
                    day_state = self.fetch_match_info()
                    if (
                        day_state is not None
                        and "terrain_grid" in day_state
                        and self.procon_client.engine is not None
                    ):
                        prev_chains = set(self.procon_client.engine.all_collected_chains)
                        prev_daily_sum = self.procon_client.engine.daily_unique_chains_sum
                        prev_udons = self.procon_client.engine.total_udons_collected
                        self.procon_client.load_from_server_json(day_state)
                        self.procon_client.engine.all_collected_chains = prev_chains
                        self.procon_client.engine.daily_unique_chains_sum = prev_daily_sum
                        self.procon_client.engine.total_udons_collected = prev_udons
                        self.procon_client.engine.current_day = day
                except Exception:
                    day_state = self.procon_client.latest_payload

            if self.procon_client.engine is not None:
                self.procon_client.engine.current_day = day

            res = self.play_turn_two_phase(day=day, match_state=day_state)
            if res.get("status") == "SUCCESS" and res.get("committed_plan") is not None:
                self.procon_client.commit_day_plan(res["committed_plan"])
            daily_results.append(res)

        return {
            "match_id": self.config.match_id,
            "match_days": match_days,
            "roles_declared": roles_declared,
            "daily_results": daily_results,
        }

if __name__ == "__main__":
    import argparse
    import sys

    if hasattr(sys.stdout, "reconfigure"):
        try:
            sys.stdout.reconfigure(encoding="utf-8")
        except Exception:
            pass

    parser = argparse.ArgumentParser(description="Procon-2026 HEXUDON Official Live Tournament HTTP Client")
    parser.add_argument("--server-url", type=str, default="http://127.0.0.1:8080", help="Official match server URL")
    parser.add_argument("--token", type=str, default="your_team_token", help="Team authentication Bearer token")
    parser.add_argument("--match-id", type=int, default=1, help="Match ID to join")
    parser.add_argument("--timeout", type=float, default=2.0, help="Server turn response timeout (seconds)")
    parser.add_argument("--dry-run", action="store_true", help="Run a local self-test dry run of the 2-phase HTTP pipeline")
    args = parser.parse_args()

    cfg = MatchConnectionConfig(
        server_url=args.server_url,
        token=args.token,
        match_id=args.match_id,
        timeout_sec=args.timeout,
    )
    if args.dry_run:
        from unittest.mock import patch, MagicMock
        from mock_server.map_generator import generate_benchmark_map

        gmap, pos = generate_benchmark_map(width=16, height=16, num_agents=4, num_chains=4, num_spots=8, seed=42)
        mock_payload = {
            "match_id": args.match_id,
            "width": 16,
            "height": 16,
            "terrain_grid": [int(t) for t in gmap.terrain_grid],
            "spots": [
                {
                    "spot_id": s.spot_id,
                    "cell_id": s.cell_id,
                    "chain_id": s.chain_id,
                    "max_stock": s.max_stock,
                    "current_stock": s.current_stock,
                }
                for s in gmap.spots.values()
            ],
            "agents": [{"agent_id": i, "cell_id": p} for i, p in enumerate(pos)],
            "match_days": 3,
            "steps_per_day": [25, 25, 25],
            "response_time_sec": args.timeout,
        }
        mock_get = MagicMock(spec=httpx.Response, status_code=200)
        mock_get.json.return_value = mock_payload
        mock_get.raise_for_status.return_value = None
        mock_post = MagicMock(spec=httpx.Response, status_code=200)
        mock_post.json.return_value = {"status": "ok"}
        mock_post.raise_for_status.return_value = None

        with ProconHTTPClient(config=cfg) as client:
            with patch.object(client.session, "get", return_value=mock_get), \
                 patch.object(client.session, "post", return_value=mock_post):
                summary = client.play_live_match()
                print(
                    f"🏆 Dry-Run Complete! Days played: {summary['match_days']} | "
                    f"Chains memorized: {len(client.procon_client.engine.all_collected_chains)} | "
                    f"Daily Sum: {client.procon_client.engine.daily_unique_chains_sum}"
                )
    else:
        with ProconHTTPClient(config=cfg) as client:
            summary = client.play_live_match()
            print(f"🏆 Live Match {summary['match_id']} Finished ({summary['match_days']} days).")
