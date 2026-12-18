# Changelog

## Unreleased

- FreeHand sessions now show reported prompt-cache expiry, an estimated five-minute countdown for Anthropic (refreshed by successful keepalives), or `unknown` when the provider does not report a lifetime. A model switch or compaction clears the countdown until the next main request.
- FreeHand sessions on GitHub Copilot prefer billed AI credits, converted to dollars, over the API list-price estimate. If the credit total is incomplete, Pulse uses the estimate when available.

## 1.5.1

- Fixed a phantom Copilot session that appeared under the project name when a subagent sent hooks under its own ID. Pulse now shows only the parent conversation, even after the subagent finishes.

## 1.5.0

- Includes the changes of 1.4.0 below (FreeHand sessions), which was not released on its own.
- The running version is shown right of the app window's tabs, as the first (greyed) item of the tray and menu bar menus, in the tray tooltip, and by `nuff-pulse --version`.
- Update check, on by default (**Check for updates** in Settings → Updates; `check_updates` in the settings file): 10 s after start and once a day, the widget asks GitHub for the newest nuff-pulse release (through the system's `curl`; nothing else is sent). A newer one shows a blue **↑ <version>** button on the bar's list, an **Update available** item in the tray menu and a line in its tooltip; Settings → Updates has **Download** (this OS's zip), **What's new**, **Skip this version** (`skipped_version`) and **Check now**. Nothing is downloaded or installed by itself. `nuff-pulse --check-update` prints what the check finds.

## 1.4.0

- [FreeHand](https://github.com/microsoft/FreeHand) sessions are listed, from `~/.freehand/sessions/` (`FREEHAND_HOME` is honoured) and, on Windows, from `~/.freehand` in running WSL distros. No plugin is needed: the session's journal gives Working, the running command, the prompts and the model, and `meta.json` the end of each turn (Done, or Error for `context_full`, `error`, `stopped_max_cost` and the other stops), the context size and the cost. The title is FreeHand's own (auto-titling or `/rename`), else the first prompt, else the first line of a headless run's task. FreeHand sessions have no liveness or Focus (they leave the bar 2 h after their last activity) and no cache countdown. Sessions moved to FreeHand's trash or deleted disappear. Only session folders changed since the start of the day are looked into. Extra roots take the kind `freehand`.

## 1.3.0

- macOS support (11 Big Sur or later, Apple silicon and Intel): `nuff-pulse-<version>-macos-universal.zip` holds `nuff-pulse.app`. The bar floats on every Space (not over full-screen apps), the tray icon is a menu bar icon, the hotkey defaults to **Ctrl+Option+P**, **Open at Login** adds a LaunchAgent, and the settings live in `~/Library/Application Support/nuff-pulse/settings.toml`. Clicking a row brings the app that hosts the session (Terminal, iTerm2, VS Code, the Claude app...) to the front with its most recent window. Liveness comes from the agent's pid (libproc): Claude by the hook's agent pid or the status file's pid, Copilot by the pids of its `inuse.<pid>.hold` and `.lock` files.
- The hook plugins record the agent's process on macOS too (`host.os` is `macos`), which Pulse uses for liveness and focus.

## 1.2.1

- Fixed phantom Copilot sessions: startup-only logs no longer appear as conversations, and cached rows disappear when VS Code or the Copilot app deletes their event logs, including temporary title-generation sessions.

## 1.2.0

- The bar's list shows each session's cost next to its context and cache countdown (dollars, as in the app window), and the total of the listed sessions in the header. **Show session cost in the list** in Settings turns it off (`bar_cost` in the settings file).
- The cache countdown no longer guesses a lifetime. Copilot: no fallback from the model name (30 min for GPT, 5 min for others) when Copilot reports neither an expiry nor a TTL. Claude: no 5 min default before a response's `cache_creation` breakdown says whether it wrote the 5-minute or the 1-hour cache. In both cases the app window and `--dump` show the cache as `unknown`, and the bar as `?`.

## 1.1.5

- Fixed Copilot session context size double-counting cached tokens: `session.usage_record` `inputTokens` already includes `cacheReadTokens` and `cacheWriteTokens`, so Pulse now reads `inputTokens` directly (and updates on `session.compaction_complete`).

## 1.1.4

- Lowered the absolute context warning/error thresholds from 300k / 500k to 250k / 350k to match Dumb swimmer in `nuff-cc` and `nuff-copilot`.

## 1.1.3

- A Claude session that ends its turn while subagents or shell commands it sent to the background still run stays Working, shown as “Waiting for subagents” or “Waiting for 2 background commands”, until each one reports back or is stopped. Before, it showed Done (and raised a Done alert) while they were still running. The subagent count includes background subagents. A background command that never finishes, such as a dev server, keeps the session Working until it is stopped.

## 1.1.2

- `nuff-pulse.exe` carries the tray's pulse-ring icon, so Explorer, the taskbar, Task Manager and shortcuts show it instead of the generic program icon.

## 1.1.1

- Copilot session cost updates as AI credits are recorded, including credits used by subagents. Saved totals still reconcile the running amount.
- Claude session cost updates while the session runs, from the Cost File that `nuff-pulse-cc` 1.0.1 writes (`~/.nuff-pulse/sessions/claude-<id>.cost.json`). Before, it appeared only once the session's process exited. Housekeeping deletes a Cost File with its session's Pulse File.

## 1.1.0

- Zoom: Ctrl+mouse wheel over the bar or the app window makes text and windows bigger or smaller (50–300 %, remembered as `zoom` in the settings file); a bar in the right half of its monitor grows to the left.

## 1.0.0

- Core (no UI yet): reads Claude Code transcripts and `~/.claude/sessions/<pid>.json`, GitHub Copilot `session-state` (`events.jsonl`, `workspace.yaml`, `inuse.<pid>.hold`) and nuff-pulse hook files; reduces them to one row per session with state, title, workspace, activity, subagents, context, cache countdown, model and cost.
- `nuff-pulse --dump` / `--watch` print what the core sees.
- Widget: floating bar (pill / list, draggable, position per monitor layout, hidden behind full-screen apps), tray icon with alert badge and menu, app window with session table, detail pane and settings, global hotkey, Focus window, Start with Windows, WSL distros, single instance.
- Bar: larger pill, header and rows; drag anywhere on it to move it (text no longer takes the press), click anywhere on the pill to expand it; context and cache figures right-aligned; alert rows tinted with a coloured edge.
- Hide a session from the bar until its next activity: right-click its row (**Hide until active**) or use **Hide from bar** in the app window; **Show on bar** brings it back.
- The app window opens at 1240 × 680, wide enough for every column of the session table next to the detail pane.
- README screenshots of the bar (pill and list) and the app window.
- Copilot cost is shown in dollars from the AI credits used (`totalNanoAiu`, $0.01 per credit) instead of premium requests and nano AIU.
- WSL folders are listed with fewer calls across the WSL boundary (idle CPU about halved).
- Install steps, resource measurements (`tools/measure.ps1`) and a CI workflow that tests, builds and releases the widget on tags `apps/nuff-pulse/v*`.
