# nuff-copilot

Good enough hooks for **GitHub Copilot only** (Copilot CLI and the GitHub Copilot app). They use Copilot's hook format and do not run in other agents.

## Dumb swimmer

The agent swims through its session until its context grows so large that its work degrades: the **Dumb zone**. This plugin keeps the agent aware of where it is and gets it to delegate to subagents, so it can finish without you stepping in, and to stop and hand off if its context still grows too large.

The **context size** is the input tokens the main conversation's last request sent (`session.usage_record` → `data.usage.inputTokens` in `~/.copilot/session-state/<sessionId>/events.jsonl`, or under `$COPILOT_HOME` when set). Subagents have contexts of their own and are not counted.

| Zone | Context size | What the agent is told |
| ---- | ------------ | ---------------------- |
| clear | under 250k, or not known yet | nothing |
| **Drift zone** | 250k and over | it is heading toward the Dumb zone: keep going until the task is done, but delegate the remaining work to subagents so the context stops growing |
| **Dumb zone** | 350k and over | stop at the next safe point, write a Handoff, then stop and offer you `/clear` |

The thresholds are absolute: the model's context window size does not change them.

A **Handoff** is what the agent leaves so a cleared session can carry on:

- working from a plan file (such as `.agents/PLAN.md`): a Handoff section at its top with what's done, what's left and the next step
- otherwise: a self-contained prompt in a code block, for you to paste into the fresh session

The agent cannot run `/clear` itself, so it offers it to you.

**Nudges** are notes only the model reads; you never see them in the conversation timeline, and they never block anything. The agent chooses where to stop.

- **After a tool call (`postToolUse`)** of the main conversation (returned as `additionalContext`):
  - a Drift Nudge each time the context size crosses up through 250k (falling back from the Dumb zone does not send one)
  - in the Dumb zone, a Nudge on the first call and on every 10th call after it; the count starts again each turn
  - subagent tool calls (`agentId` present) and failed tool calls neither carry a Nudge nor advance the count
- **On your prompt (`userPromptTransformed`)** in the Dumb zone (appended to `modifiedTransformedPrompt`): a reminder to do what you asked, keep it small, refresh the Handoff and offer `/clear` again. Slash commands (prompts starting with `/`) and system notifications get nothing.
- **Turn end (`agentStop`)**: resets the per-turn tool-call counter for the next turn.
- **Session end (`sessionEnd`)**: removes the session's state file.
- **`/clear` or `/compact`**: `/clear` starts a fresh session; after compaction (`session.compaction_complete`), once the context size is back under 350k the Nudges stop, and climbing back over a threshold sends them again.

Per-session state (current zone and turn call counter) is kept in `$COPILOT_PLUGIN_DATA/swimmer/<sessionId>.json` (or the OS temp directory when `$COPILOT_PLUGIN_DATA` is unset) under a short file lock. Every hook fails open and exits `0`.

## Limitations

- **Sandboxed sessions**: when Copilot's local sandbox is enabled, command hooks may not have read access to `~/.copilot/session-state/<sessionId>/events.jsonl`. When the log cannot be read, context size is treated as unknown and no Nudges are sent.
- **Copilot in the cloud**: cloud jobs run non-interactively with a single prompt and no `/clear`, so the nudges are meant for local interactive sessions (Copilot CLI and the GitHub Copilot app).

## Prerequisites

- Python 3.10+: on Windows the `py` launcher (`py -3 --version`), on Linux and macOS `python3` on `PATH`. Without Python the hooks do nothing.
- On Windows, PowerShell 7 (`pwsh`), which Copilot uses to run hooks.

## Development

```bash
py -3 -m unittest discover -s plugins/nuff-copilot/tests
```

On Linux and macOS, use `python3` in place of `py -3`.
