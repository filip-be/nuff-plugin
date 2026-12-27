"""Dumb swimmer hooks for GitHub Copilot.

Keeps the agent aware of its context size and nudges it to delegate to subagents,
then to hand off, before its work degrades. Reads live main-thread context size from Copilot's session event
log (`~/.copilot/session-state/<sessionId>/events.jsonl`) and persists per-session
zone and turn call counters under `$COPILOT_PLUGIN_DATA` (or the OS temp dir).

Usage: swimmer.py <postToolUse|userPromptTransformed|agentStop|sessionEnd>
Hook input JSON on stdin. Fails open: never blocks, always exits 0.
"""

import json
import os
import re
import sys
import tempfile
import time
from pathlib import Path

DRIFT_TOKENS = 250_000
DUMB_TOKENS = 350_000
NUDGE_EVERY = 10

CLEAR = {"zone": "clear", "calls": 0}
ZONES = {"clear", "drift", "dumb"}
SESSION_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
LOCK_WAIT = 0.5  # seconds; fail open if lock is busy
CHUNK_SIZE = 65_536

COMPACTION_EVENTS = ("session.compaction_complete", "compaction_complete")
COMPACTION_TOKEN_FIELDS = ("postCompactionTokens", "currentTokens", "tokensAfter")

HANDOFF = (
    "Write a Handoff so a fresh session can carry on: if you are working from a plan file "
    "(such as .agents/PLAN.md), add a Handoff section at its top with what's done, what's left "
    "and the next step; otherwise give the user a self-contained prompt in a code block to paste "
    "into a fresh session. Then stop and offer the user to run /clear and continue in a fresh "
    "session (you cannot run /clear yourself)."
)


# --- pure swimmer logic -----------------------------------------------------


def format_tokens(tokens: int) -> str:
    """`173k` for 173,456 tokens (thousands, rounded down); under 1k the plain number."""
    whole = max(0, int(tokens))
    return str(whole) if whole < 1000 else f"{whole // 1000}k"


def zone_of(tokens: int | None) -> str:
    """The zone of a context size; an unknown size counts as clear."""
    if tokens is None:
        return "clear"
    if tokens >= DUMB_TOKENS:
        return "dumb"
    if tokens >= DRIFT_TOKENS:
        return "drift"
    return "clear"


def drift_nudge(tokens: int) -> str:
    return (
        f"nuff-copilot: your context size is {format_tokens(tokens)} tokens, past {format_tokens(DRIFT_TOKENS)}: "
        f"you are in the Drift zone, heading toward the Dumb zone at {format_tokens(DUMB_TOKENS)}, "
        "where your work degrades. Keep going until the task is done, but stop your context from growing "
        "much further: from now on, delegate the remaining work to subagents, except for small steps that "
        "add little to your context. Give each subagent a self-contained brief and ask for a short report "
        "back; keep the coordination, the decisions and checking the results for yourself. You do not need "
        "to ask the user before delegating, and do not stop or hand off because of your context size yet."
    )


def dumb_nudge(tokens: int) -> str:
    return (
        f"nuff-copilot: your context size is {format_tokens(tokens)} tokens: you are in the Dumb zone "
        f"({format_tokens(DUMB_TOKENS)} and over), where your work degrades. Stop at the next safe "
        "point: one where the work is consistent, with no change half-made and nothing left broken "
        "that worked before. Finish only what it takes to get there, and do not start a new task. "
        + HANDOFF
    )


def prompt_reminder(tokens: int) -> str:
    return (
        f"nuff-copilot: your context size is {format_tokens(tokens)} tokens: you are still in the Dumb zone "
        f"({format_tokens(DUMB_TOKENS)} and over). Do what the user asks, keeping it small. At the end, "
        "write or refresh the Handoff. "
        + HANDOFF
    )


def swim(prev: dict, tokens: int | None) -> tuple[dict, str | None]:
    """One main-conversation tool call at `tokens`: the next state and its Nudge, if any.

    A Drift Nudge on crossing up from clear; in the Dumb zone the first call and
    every NUDGE_EVERY-th after it, counted within the turn.
    """
    prev_zone = prev.get("zone") if prev.get("zone") in ZONES else "clear"
    prev_calls = prev.get("calls") if type(prev.get("calls")) is int and prev.get("calls") >= 0 else 0

    zone = zone_of(tokens)
    calls = (prev_calls if prev_zone == "dumb" else 0) + 1 if zone == "dumb" else 0
    state = {"zone": zone, "calls": calls}

    if tokens is not None and zone == "drift" and prev_zone == "clear":
        return state, drift_nudge(tokens)
    if tokens is not None and zone == "dumb" and calls % NUDGE_EVERY == 1:
        return state, dumb_nudge(tokens)
    return state, None


def is_users_own(prompt: object) -> bool:
    """True for a non-empty prompt that is not a slash command."""
    if not isinstance(prompt, str):
        return False
    stripped = prompt.lstrip()
    return bool(stripped) and not stripped.startswith("/")


def reminder_for(tokens: int | None) -> str | None:
    """The reminder a user prompt at `tokens` carries, if any."""
    return prompt_reminder(tokens) if tokens is not None and zone_of(tokens) == "dumb" else None


# --- reading context size from Copilot's events.jsonl -----------------------


def _positive_int(value: object) -> int | None:
    return value if type(value) is int and value > 0 else None


def copilot_home() -> Path:
    env = os.environ.get("COPILOT_HOME", "").strip()
    return Path(env) if env else Path.home() / ".copilot"


def events_path(session_id: str, home: Path | None = None) -> Path | None:
    if not isinstance(session_id, str) or not SESSION_ID.fullmatch(session_id):
        return None
    base = Path(home) if home is not None else copilot_home()
    return base / "session-state" / session_id / "events.jsonl"


def _read_lines_reverse(path: Path, chunk_size: int = CHUNK_SIZE):
    """Yield lines from `path` in reverse order without reading the whole file."""
    with path.open("rb") as stream:
        stream.seek(0, os.SEEK_END)
        pos = stream.tell()
        carry = b""
        while pos > 0:
            step = min(chunk_size, pos)
            pos -= step
            stream.seek(pos)
            data = stream.read(step) + carry
            parts = data.split(b"\n")
            carry = parts[0]
            for raw in reversed(parts[1:]):
                if raw:
                    yield raw.decode("utf-8", errors="replace")
        if carry:
            yield carry.decode("utf-8", errors="replace")


def extract_context_tokens(event: dict) -> tuple[bool, int | None]:
    """Return `(is_authoritative, tokens)` for one event from `events.jsonl`."""
    kind = event.get("type")
    if kind not in ("session.usage_record", *COMPACTION_EVENTS):
        return False, None

    data = event.get("data")
    if not isinstance(data, dict):
        data = {}

    # Ignore subagent records: subagents have contexts of their own.
    if event.get("agentId") is not None or data.get("parentToolCallId") is not None:
        return False, None

    if kind == "session.usage_record":
        usage = data.get("usage")
        if not isinstance(usage, dict):
            return False, None
        if usage.get("parentToolCallId") is not None:
            return False, None
        interaction = usage.get("interactionType")
        if interaction is not None and interaction != "conversation-agent":
            return False, None
        tokens = _positive_int(usage.get("inputTokens"))
        return (True, tokens) if tokens is not None else (False, None)

    # Compaction completed: use its post-compaction size if reported, else clear
    # until the next main-thread usage record arrives.
    for field in COMPACTION_TOKEN_FIELDS:
        tokens = _positive_int(data.get(field))
        if tokens is not None:
            return True, tokens
    return True, None


def tokens_now(session_id: str, home: Path | None = None) -> int | None:
    """Latest main-thread context size for `session_id`, or None when unknown."""
    path = events_path(session_id, home=home)
    if path is None:
        return None
    try:
        for line in _read_lines_reverse(path):
            if "session.usage_record" not in line and "compaction_complete" not in line:
                continue
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if not isinstance(event, dict):
                continue
            found, tokens = extract_context_tokens(event)
            if found:
                return tokens
    except OSError:
        return None
    return None


# --- per-session state persistence ------------------------------------------


def state_dir() -> Path:
    plugin_data = os.environ.get("COPILOT_PLUGIN_DATA", "").strip()
    if plugin_data:
        return Path(plugin_data) / "swimmer"
    return Path(tempfile.gettempdir()) / "nuff-copilot-swimmer"


def state_path(session_id: str, folder: Path | None = None) -> Path | None:
    if not isinstance(session_id, str) or not SESSION_ID.fullmatch(session_id):
        return None
    base = Path(folder) if folder is not None else state_dir()
    return base / f"{session_id}.json"


def _lock(fd: int) -> bool:
    deadline = time.monotonic() + LOCK_WAIT
    while True:
        try:
            if os.name == "nt":
                import msvcrt

                os.lseek(fd, 0, os.SEEK_SET)
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return True
        except OSError:
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.01)


def _unlock(fd: int) -> None:
    if os.name == "nt":
        import msvcrt

        os.lseek(fd, 0, os.SEEK_SET)
        msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
    else:
        import fcntl

        fcntl.flock(fd, fcntl.LOCK_UN)


def _parse_state(raw: bytes) -> dict:
    try:
        data = json.loads(raw.decode("utf-8"))
    except (ValueError, UnicodeDecodeError):
        return dict(CLEAR)
    if not isinstance(data, dict):
        return dict(CLEAR)
    zone = data.get("zone") if data.get("zone") in ZONES else "clear"
    calls = data.get("calls") if type(data.get("calls")) is int and data.get("calls") >= 0 else 0
    return {"zone": zone, "calls": calls}


def update_state(session_id: str, fn, folder: Path | None = None):
    """Atomically read, transform, and persist `session_id`'s SwimmerState.

    `fn(prev)` returns `(next_state, result)`. Fails open (returns None) if the
    lock cannot be acquired or the filesystem refuses access.
    """
    path = state_path(session_id, folder=folder)
    if path is None:
        return None
    try:
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_BINARY", 0)
        fd = os.open(path, flags, 0o600)
    except OSError:
        return None
    try:
        if not _lock(fd):
            return None
        try:
            os.lseek(fd, 0, os.SEEK_SET)
            chunks = []
            while True:
                chunk = os.read(fd, 4096)
                if not chunk:
                    break
                chunks.append(chunk)
            prev = _parse_state(b"".join(chunks))
            next_state, result = fn(prev)
            encoded = json.dumps(next_state, separators=(",", ":")).encode("utf-8")
            os.lseek(fd, 0, os.SEEK_SET)
            os.ftruncate(fd, 0)
            view = memoryview(encoded)
            while view:
                view = view[os.write(fd, view):]
            return result
        finally:
            _unlock(fd)
    except OSError:
        return None
    finally:
        os.close(fd)


def clear_state(session_id: str, folder: Path | None = None) -> None:
    path = state_path(session_id, folder=folder)
    if path is None:
        return
    try:
        path.unlink(missing_ok=True)
    except OSError:
        pass


# --- hook dispatch ----------------------------------------------------------


def _reset_calls(prev: dict) -> tuple[dict, None]:
    return {"zone": prev["zone"], "calls": 0}, None


def handle(
    event: str | None,
    payload: dict,
    *,
    home: Path | None = None,
    folder: Path | None = None,
) -> dict | None:
    """Process one Copilot hook event and return its JSON output, or None."""
    session_id = payload.get("sessionId")
    if not isinstance(session_id, str) or not SESSION_ID.fullmatch(session_id):
        return None

    if event == "sessionEnd":
        clear_state(session_id, folder=folder)
        return None

    # Subagent hooks carry `agentId`; only the main conversation counts.
    if payload.get("agentId") is not None:
        return None

    if event == "agentStop":
        update_state(session_id, _reset_calls, folder=folder)
        return None

    if event == "postToolUse":
        tool_result = payload.get("toolResult")
        if isinstance(tool_result, dict) and tool_result.get("resultType") not in (None, "success"):
            return None
        tokens = tokens_now(session_id, home=home)
        nudge = update_state(session_id, lambda prev: swim(prev, tokens), folder=folder)
        return {"additionalContext": nudge} if nudge is not None else None

    if event == "userPromptTransformed":
        update_state(session_id, _reset_calls, folder=folder)
        if not is_users_own(payload.get("prompt")):
            return None
        transformed = payload.get("transformedPrompt")
        if not isinstance(transformed, str) or not transformed:
            return None
        reminder = reminder_for(tokens_now(session_id, home=home))
        if reminder is None:
            return None
        return {"modifiedTransformedPrompt": f"{transformed}\n\n{reminder}"}

    return None


def read_stdin() -> dict:
    try:
        payload = json.load(sys.stdin.buffer)
    except (ValueError, OSError):
        return {}
    return payload if isinstance(payload, dict) else {}


def main(argv: list[str]) -> None:
    event = argv[1] if len(argv) == 2 else None
    result = handle(event, read_stdin())
    if result is not None:
        sys.stdout.write(json.dumps(result, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    try:
        main(sys.argv)
    except Exception:  # noqa: BLE001 - fail open: never disturb the session
        pass
    sys.exit(0)
