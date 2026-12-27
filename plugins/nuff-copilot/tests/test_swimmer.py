"""Tests for nuff-copilot Dumb swimmer hooks."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "hooks"))
import swimmer  # noqa: E402

SCRIPT = Path(__file__).resolve().parents[1] / "hooks" / "swimmer.py"


def write_events(home: Path, session_id: str, events: list[dict]) -> Path:
    path = home / "session-state" / session_id / "events.jsonl"
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as stream:
        for ev in events:
            stream.write(json.dumps(ev) + "\n")
    return path


def usage_event(
    tokens: int,
    *,
    agent_id: str | None = None,
    parent_tool_call_id: str | None = None,
    interaction_type: str = "conversation-agent",
) -> dict:
    usage = {
        "inputTokens": tokens,
        "cacheReadTokens": tokens // 2,
        "cacheWriteTokens": 0,
        "interactionType": interaction_type,
    }
    data: dict = {"usage": usage}
    if parent_tool_call_id is not None:
        data["parentToolCallId"] = parent_tool_call_id
    event: dict = {"type": "session.usage_record", "data": data}
    if agent_id is not None:
        event["agentId"] = agent_id
    return event


class PureSwimmerTests(unittest.TestCase):
    def test_zone_of(self):
        self.assertEqual(swimmer.zone_of(None), "clear")
        self.assertEqual(swimmer.zone_of(249_999), "clear")
        self.assertEqual(swimmer.zone_of(250_000), "drift")
        self.assertEqual(swimmer.zone_of(349_999), "drift")
        self.assertEqual(swimmer.zone_of(350_000), "dumb")

    def test_format_tokens(self):
        self.assertEqual(swimmer.format_tokens(0), "0")
        self.assertEqual(swimmer.format_tokens(999), "999")
        self.assertEqual(swimmer.format_tokens(1_000), "1k")
        self.assertEqual(swimmer.format_tokens(173_999), "173k")
        self.assertEqual(swimmer.format_tokens(350_000), "350k")

    def _run_sequence(self, sizes, start=None):
        state = dict(start or swimmer.CLEAR)
        nudged = []
        for idx, tokens in enumerate(sizes):
            state, nudge = swimmer.swim(state, tokens)
            if nudge is not None:
                nudged.append(idx)
        return state, nudged

    def test_swim_clear_and_unknown(self):
        _, nudged = self._run_sequence([0, 100_000, None, 249_999])
        self.assertEqual(nudged, [])

    def test_swim_drift_crossing(self):
        _, nudge = swimmer.swim(swimmer.CLEAR, 260_000)
        self.assertIn("Drift zone", nudge)
        self.assertIn("260k", nudge)
        self.assertIn("Keep going until the task is done", nudge)
        self.assertIn("delegate the remaining work to subagents", nudge)
        self.assertIn("nuff-copilot:", nudge)

        self.assertEqual(self._run_sequence([260_000, 270_000, 340_000])[1], [0])
        self.assertEqual(self._run_sequence([260_000, 270_000, 50_000, 280_000])[1], [0, 3])
        self.assertEqual(self._run_sequence([260_000, None, 280_000])[1], [0, 2])

    def test_swim_falling_from_dumb_to_drift_no_nudge(self):
        self.assertEqual(self._run_sequence([360_000, 300_000])[1], [0])

    def test_swim_dumb_every_10th_call(self):
        _, nudge = swimmer.swim(swimmer.CLEAR, 370_000)
        self.assertIn("Dumb zone", nudge)
        self.assertIn("no change half-made", nudge)
        self.assertIn("Handoff", nudge)
        self.assertIn(".agents/PLAN.md", nudge)
        self.assertIn("/clear", nudge)

        _, nudged = self._run_sequence([370_000] * 25)
        self.assertEqual(nudged, [0, 10, 20])

    def test_swim_reentry_and_turn_reset(self):
        self.assertEqual(self._run_sequence([360_000, 360_000, 100_000, 360_000])[1], [0, 3])
        before, _ = self._run_sequence([360_000, 360_000, 360_000])
        self.assertEqual(before, {"zone": "dumb", "calls": 3})
        _, nudge = swimmer.swim({**before, "calls": 0}, 360_000)
        self.assertIsNotNone(nudge)

    def test_prompt_filters_and_reminders(self):
        self.assertTrue(swimmer.is_users_own("keep going"))
        self.assertFalse(swimmer.is_users_own(""))
        self.assertFalse(swimmer.is_users_own("   "))
        self.assertFalse(swimmer.is_users_own("/compact"))
        self.assertFalse(swimmer.is_users_own("  /clear"))
        self.assertFalse(swimmer.is_users_own(None))

        self.assertIsNone(swimmer.reminder_for(None))
        self.assertIsNone(swimmer.reminder_for(349_999))
        self.assertIn("still in the Dumb zone", swimmer.reminder_for(350_000))


class EventsLogTests(unittest.TestCase):
    def test_reads_latest_main_thread_usage_ignoring_subagents(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            sid = "sess-1234"
            write_events(home, sid, [
                {"type": "session.start", "data": {}},
                usage_event(320_000),
                usage_event(15_000, agent_id="sub-1", interaction_type="conversation-subagent"),
                usage_event(18_000, parent_tool_call_id="tc-9"),
                {"type": "tool.execution_complete", "data": {"toolName": "view"}},
            ])
            self.assertEqual(swimmer.tokens_now(sid, home=home), 320_000)

    def test_reads_across_large_file_chunks(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            sid = "sess-big"
            events = [usage_event(510_000)] + [
                {"type": "tool.execution_complete", "data": {"output": "x" * 2000}}
                for _ in range(60)
            ]
            write_events(home, sid, events)
            self.assertEqual(swimmer.tokens_now(sid, home=home), 510_000)

    def test_compaction_resets_stale_pre_compaction_usage(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            sid = "sess-compact"
            write_events(home, sid, [
                usage_event(550_000),
                {"type": "session.compaction_complete", "data": {}},
            ])
            self.assertIsNone(swimmer.tokens_now(sid, home=home))

            write_events(home, sid, [
                usage_event(550_000),
                {"type": "session.compaction_complete", "data": {"postCompactionTokens": 90_000}},
            ])
            self.assertEqual(swimmer.tokens_now(sid, home=home), 90_000)

    def test_invalid_session_id_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertIsNone(swimmer.tokens_now("../escape", home=Path(tmp)))


class HookHandlerTests(unittest.TestCase):
    def test_full_lifecycle(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "copilot"
            state = root / "state"
            sid = "session-abc"

            def tool_call(agent_id=None, result_type="success"):
                payload = {
                    "sessionId": sid,
                    "toolName": "view",
                    "toolResult": {"resultType": result_type, "textResultForLlm": "ok"},
                }
                if agent_id is not None:
                    payload["agentId"] = agent_id
                return swimmer.handle("postToolUse", payload, home=home, folder=state)

            # Below 250k: no nudge
            write_events(home, sid, [usage_event(100_000)])
            self.assertIsNone(tool_call())

            # Enter Drift zone: subagent ignored, first main call nudges, second doesn't
            write_events(home, sid, [usage_event(280_000)])
            self.assertIsNone(tool_call(agent_id="explore-1"))
            self.assertIsNone(tool_call(result_type="failure"))
            drift = tool_call()
            self.assertIsNotNone(drift)
            self.assertIn("Drift zone", drift["additionalContext"])
            self.assertIsNone(tool_call())

            # Enter Dumb zone: nudges on call 1 and call 11
            write_events(home, sid, [usage_event(400_000)])
            first_dumb = tool_call()
            self.assertIn("Dumb zone", first_dumb["additionalContext"])
            for _ in range(9):
                self.assertIsNone(tool_call())
            eleventh = tool_call()
            self.assertIn("Dumb zone", eleventh["additionalContext"])

            # agentStop resets per-turn call counter
            self.assertIsNone(swimmer.handle("agentStop", {"sessionId": sid}, home=home, folder=state))
            after_stop = tool_call()
            self.assertIn("Dumb zone", after_stop["additionalContext"])

            # userPromptTransformed appends reminder and resets counter
            prompt_out = swimmer.handle(
                "userPromptTransformed",
                {"sessionId": sid, "prompt": "keep going", "transformedPrompt": "keep going"},
                home=home,
                folder=state,
            )
            self.assertIsNotNone(prompt_out)
            self.assertTrue(prompt_out["modifiedTransformedPrompt"].startswith("keep going\n\n"))
            self.assertIn("still in the Dumb zone", prompt_out["modifiedTransformedPrompt"])

            # Slash command gets no reminder
            slash_out = swimmer.handle(
                "userPromptTransformed",
                {"sessionId": sid, "prompt": "/compact", "transformedPrompt": "/compact"},
                home=home,
                folder=state,
            )
            self.assertIsNone(slash_out)

            # sessionEnd cleans up state file
            self.assertTrue((state / f"{sid}.json").exists())
            swimmer.handle("sessionEnd", {"sessionId": sid}, home=home, folder=state)
            self.assertFalse((state / f"{sid}.json").exists())

    def test_cli_subprocess_fails_open_and_emits_json(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / "copilot"
            plugin_data = root / "plugin-data"
            sid = "cli-test-1"
            write_events(home, sid, [usage_event(280_000)])

            env = {
                **__import__("os").environ,
                "COPILOT_HOME": str(home),
                "COPILOT_PLUGIN_DATA": str(plugin_data),
            }
            payload = json.dumps({
                "sessionId": sid,
                "toolName": "view",
                "toolResult": {"resultType": "success", "textResultForLlm": "ok"},
            })
            proc = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "postToolUse"],
                input=payload,
                text=True,
                capture_output=True,
                env=env,
                check=False,
            )
            self.assertEqual(proc.returncode, 0)
            out = json.loads(proc.stdout)
            self.assertIn("Drift zone", out["additionalContext"])

            # Bad stdin fails open with exit 0 and empty stdout
            bad = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "postToolUse"],
                input="not-json",
                text=True,
                capture_output=True,
                env=env,
                check=False,
            )
            self.assertEqual(bad.returncode, 0)
            self.assertEqual(bad.stdout.strip(), "")


if __name__ == "__main__":
    unittest.main()
