# nuff-cc

Good enough mods for **Claude Code only**. A mod is a hooks module (`hooks/hooks.json` → `modules`) that changes Claude Code's own interface or behaviour; GitHub Copilot has no equivalent, so this plugin does nothing there.

## Mods

### Open in VS Code

Opens the current session's folder (its worktree, when it has one) in VS Code with `code -r <folder>`:

- the folder is already open in a window → that window is focused
- otherwise → the most recently used VS Code window switches to the folder
- no VS Code window open → VS Code starts

| Trigger | Where |
| ------- | ----- |
| **Open in VS Code** button above the prompt | Claude desktop app only |
| `/vscode` | everywhere (terminal, desktop, VS Code) |

Neither trigger starts a model turn.

### Status line

The **Open in VS Code** band in the Claude desktop app doubles as a status line: the figures on the left, the button on the right.

```
173k · ◷ 53m · $1.23                           [Open in VS Code]
```

Desktop app only, hidden while a survey shows. The terminal has its own `statusLine`; the VS Code extension shows the cache itself.

| Segment | Means | Colour |
| ------- | ----- | ------ |
| `173k` | input tokens the next request re-sends (thousands, rounded down; under 1k the plain number) | default; `warning` at ≥ 250k or ≥ 60% of the context window; `error` at ≥ 350k or ≥ 80% |
| `◷ 53m` | whole minutes left on the main conversation's prompt cache | `success` above 15m; `warning` from 15m down to `<1m` |
| `◷ <1m` | under a minute left | `warning` |
| `cold` | the cache has expired or was invalidated | `error` |
| `cache off` | `DISABLE_PROMPT_CACHING` is set | dim |
| `$1.23` | what the session has cost so far in US dollars, as `/cost` and the terminal `statusLine` (`cost.total_cost_usd`) total it, to the cent | default |

Each segment is hidden until it has a figure; ` · ` separates the ones that show.

How the figures move:

- **Context** — seeded at session start (so a resumed or forked session shows it at once), then updated after every main-thread turn.
- **Cache countdown** — restarts at 60 minutes whenever a main-thread model request reads or writes the prompt cache. Subagent requests are ignored: they cache a different prefix. While a turn runs, the last countdown stays. The line redraws once a minute.
- **Resume / fork** — the countdown starts from the resumed transcript's last response; `cold` when Claude Code says the cache has likely expired.
- **Cost** — seeded at session start, then updated whenever Claude Code's cost total grows (subagent requests included, as in `/cost`). Hidden while it is $0.
- **`/clear`** — all segments hide until new figures arrive.
- **`/compact`** (or an auto-compact) — the context size hides until the next response; the cache is `cold` until the next request that caches; the cost stays.
- **Model switch** — `cold` (the new model has no cache of this conversation); restoring the model on resume does not count.

Limitations:

- The TTL is **hardcoded to 60 minutes**, not detected. It is 5 minutes with an API key, Bedrock, Vertex or Foundry, once a subscription draws on usage credits, or with `FORCE_PROMPT_CACHING_5M`; Enterprise is unverified. In those cases the countdown is too optimistic (a resume still turns `cold` correctly, since it uses Claude Code's own TTL).
- The plugin API reports the real `cache_ttl` only when the model is switched, so the mod cannot learn it up front (the terminal `statusLine` payload does carry it).
- Rewind is not handled: the countdown keeps running from the last request.

### Dumb swimmer

The agent swims through its session until its context grows so large that its work degrades: the **Dumb zone**. This mod keeps the agent aware of where it is and gets it to delegate to subagents, so it can finish without you stepping in, and to stop and hand off if its context still grows too large. It works everywhere Claude Code runs mods (terminal, desktop, VS Code).

The **context size** is the figure the status line shows: the input tokens the main conversation's next request re-sends. Subagents have contexts of their own and are not counted.

| Zone | Context size | What the agent is told |
| ---- | ------------ | ---------------------- |
| clear | under 250k, or not known yet | nothing |
| **Drift zone** | 250k and over | it is heading toward the Dumb zone: keep going until the task is done, but delegate the remaining work to subagents so the context stops growing |
| **Dumb zone** | 350k and over | stop at the next safe point, write a Handoff, then stop and offer you `/clear` |

The thresholds are absolute: the window's size does not change them. They are the status line's warning and error figures, but the status line also colours at 60% and 80% of the window, and the nudges ignore that rule.

A **Handoff** is what the agent leaves so a cleared session can carry on:

- working from a plan file (such as `.agents/PLAN.md`): a Handoff section at its top with what's done, what's left and the next step
- otherwise: a self-contained prompt in a code block, for you to paste into the fresh session

The agent cannot run `/clear` itself, so it offers it to you.

**Nudges** are notes only the model reads; you never see them, and they never block anything. The agent chooses where to stop.

- **After a tool call** of the main conversation:
  - a Drift Nudge each time the context size crosses up through 250k (falling back from the Dumb zone does not send one)
  - in the Dumb zone, a Nudge on the first call and on every 10th call after it; the count starts again each turn
- **On your prompt** in the Dumb zone: a reminder to do what you asked, keep it small, refresh the Handoff and offer `/clear` again. Only prompts you type count (at the prompt or through Remote Control). Slash commands such as `/compact`, hidden prompts, and messages from other sessions, the SDK, notifications or scheduled tasks get nothing.
- **`/clear` or `/compact`**: once the context size is back under 350k the Nudges stop; climbing back over a threshold sends them again.

The nudges are always on.

## Prerequisites

- VS Code's `code` command on `PATH` (`code --version`). If it is missing, the mod says so in a toast or the command output:
  - Windows: reinstall VS Code with **Add to PATH** ticked
  - macOS/Linux: in VS Code run **Shell Command: Install 'code' command in PATH**

## Development

```bash
claude plugin validate plugins/nuff-cc
claude plugin test plugins/nuff-cc
```

To try changes live, start Claude Code with `--plugin-dir plugins/nuff-cc`.
