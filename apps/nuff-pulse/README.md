# <img src="docs/icon.png" alt="" width="32" align="top"> nuff-pulse

A small Windows and macOS widget that lists your active local agent sessions from Claude Code, GitHub Copilot and [FreeHand](https://github.com/microsoft/FreeHand), with their state (Working, Needs you, Done, Error), context size and prompt-cache countdown.

Windows 10 or 11 (x64), and macOS 11 or later (Apple silicon or Intel). On Windows, Claude Code, Copilot CLI and FreeHand sessions inside WSL are listed too (FreeHand runs on Windows only in WSL).

The floating bar, collapsed to a pill and expanded to the session list:

<img src="docs/screenshots/bar-pill.png" alt="The bar collapsed to a pill: 1 needs you, 1 error, 1 done, 2 working, cache 2m" width="367">

<img src="docs/screenshots/bar-list.png" alt="The bar expanded: one row per session with state, activity, cost, context, cache countdown, runtime and workspace, and the total cost in the header" width="460">

The app window, with every session of the day and the selected one's details:

<img src="docs/screenshots/app-window.png" alt="The app window: session table on the left, detail pane on the right" width="1240">

<sub>Screenshots in the dark theme, with made-up sessions. The app window is shown without its Windows title bar.</sub>

## Install

1. Download `nuff-pulse-<version>-windows-x64.zip` from the [nuff-plugin releases](https://github.com/filip-be/nuff-plugin/releases) (tags `apps/nuff-pulse/v*`). Each zip has a `.sha256` file next to it.
2. Extract it to a folder of your own, for example `%LOCALAPPDATA%\Programs\nuff-pulse`, and run `nuff-pulse.exe`. The bar appears in the top-right corner and an icon appears in the tray. There is no installer.
3. Optional: tick **Start with Windows** in the tray menu.
4. Recommended: install the hook plugin of each agent you use. They make Needs you, Done and Ended exact; without them the widget infers these from the session logs. Both come from the `nuff-plugin` marketplace (`filip-be/nuff-plugin`) and need Python 3.10+ (the `py` launcher on Windows, `python3` in WSL):
   - Claude Code: `/plugin marketplace add filip-be/nuff-plugin`, then `/plugin install nuff-pulse-cc@nuff-plugin`.
   - GitHub Copilot: in Copilot CLI, `/plugin marketplace add filip-be/nuff-plugin`, then `/plugin install nuff-pulse-copilot@nuff-plugin`. The GitHub Copilot app and VS Code's Copilot agent host load Copilot CLI plugins too.

   For agents inside WSL, install the plugin in the agent that runs in the distro.

   FreeHand needs no plugin: its session files say all the widget reads.

The exe is not code-signed, so SmartScreen may warn the first time; **More info → Run anyway** starts it.

To update, quit the widget from the tray menu and replace `nuff-pulse.exe`. The widget says when a newer release is out (see **Updates** below). To uninstall, untick Start with Windows, quit, and delete the folder, `%APPDATA%\nuff-pulse` (settings) and `%USERPROFILE%\.nuff-pulse` (hook files). The widget never writes to `~/.claude`, `~/.copilot` or `~/.freehand`.

### macOS

1. Download `nuff-pulse-<version>-macos-universal.zip` from the same releases, or from the `nuff-pulse-macos` artifact of a CI run (a zip that holds this zip). Unzip it and move `nuff-pulse.app` to `/Applications` (or anywhere you like).
2. The app is signed ad hoc, not notarized, so macOS blocks the first start. Either run `xattr -dr com.apple.quarantine /Applications/nuff-pulse.app` in Terminal, or open it once, then **System Settings → Privacy & Security → Open Anyway**.
3. Open it: the bar appears in the top-right corner and an icon in the menu bar; there is no Dock icon. Optional: **Open at Login** in the menu bar icon's menu (a LaunchAgent, `~/Library/LaunchAgents/io.github.filip-be.nuff-pulse.plist`; it takes effect at the next login).
4. Recommended: the hook plugins, as above. They use `python3` (the Command Line Tools' one is enough: `xcode-select --install`).

To uninstall, untick Open at Login, quit from the menu bar icon, and delete `nuff-pulse.app`, `~/Library/Application Support/nuff-pulse` (settings) and `~/.nuff-pulse` (hook files).

What differs on macOS:

- The tray icon is a menu bar icon: a click opens its menu (Show bar, Open app, Settings, Open at Login, Quit).
- The hotkey defaults to **Ctrl+Option+P**; in Settings, `Cmd` and `Option` name the macOS keys (`Win` and `Alt` mean the same keys). Zoom is **Cmd** + mouse wheel or a trackpad pinch; **Cmd+0** resets it.
- The bar is on every Space; a full-screen app has a Space of its own, where the bar does not appear.
- Clicking a row brings the app that hosts the session (Terminal, iTerm2, VS Code, the Claude app, …) to the front with its most recent window: choosing one window of an app would need the Accessibility permission, which the widget does not ask for. A session under `tmux` or `screen` has no app above it and is not focused.
- Liveness goes by pid (libproc): a Claude session by its hook's agent pid or its status file's pid, a Copilot session by the pids of its `inuse.<pid>.hold` and `.lock` files.
- Bar positions are in points, not pixels; the copied resume command is for a POSIX shell (`cd '…' && …`).

## Using it

- **Floating bar**: borderless, always on top, drag it anywhere (grab it by any part, rows included); its position is remembered per monitor layout. It hides while a full-screen app is in front. Two modes: a **pill** (counts and the most urgent cache countdown) and a **list** (one row per active session: state ring, title, state · activity, cost, context, cache countdown, runtime and workspace; the header adds up the cost of the listed sessions). Click the pill to expand it; `–` in the list collapses it. Right-click a row and choose **Hide until active** to take a stale session off the bar: it comes back by itself with its next activity (a hidden session raises no alert; hiding is not kept across restarts). **Win+Alt+P** (configurable) toggles pill ↔ list.
- **Zoom**: hold **Ctrl** and turn the mouse wheel over the bar or the app window to make text and windows bigger or smaller (10 % per notch, 50–300 %); **Ctrl+0** resets it. Both windows share one zoom, kept in the settings file as `zoom`. A bar in the right half of its monitor grows to the left.
- **Click a row** to clear its alert and bring its window to the front: Windows Terminal, VS Code (the window whose title has the workspace folder), the GitHub Copilot app or the Claude app. Any other host is left alone rather than focusing a wrong window. WSL sessions are matched by window title.
- **Tray icon**: a badge with the number of alerts, blinking while a session needs you. Left click shows or hides the bar; the menu has Show bar, Open app, Settings, Start with Windows and Quit.
- **App window** (`app` on the bar, or the tray): today's sessions with state, title, runtime, context, cache, model and cost, and a detail pane (workspace, branch, model, context meter, cache expiry, subagents, permission mode, last prompt, recent state changes, Focus window, Copy resume command, Hide from bar / Show on bar). Hidden sessions are marked “(hidden)”. Cost is in dollars: for Claude the list-price total Claude Code keeps (notional on a subscription), live while the session runs when `nuff-pulse-cc` writes its Cost File, else as Claude Code saved it when the session last exited; for Copilot the GitHub AI credits used at $0.01 each, updated as requests are recorded, including subagents. If live Copilot accounting is incomplete, Pulse shows the last reported total, if available. For FreeHand, Pulse prefers the complete billed Copilot credit total (`meta.json` `nano_aiu`, in billionths of a credit). If it is missing or null, Pulse uses FreeHand's API list-price estimate (`cost_usd`) when known. The detail pane distinguishes credits from estimates.
- **Version and updates**: the running version is shown right of the app window's tabs, at the top of the tray menu, in the tray tooltip and by `nuff-pulse --version`. With **Check for updates** on (the default; `check_updates` in the settings file), the widget asks GitHub for the newest nuff-pulse release 10 s after it starts and once a day while it runs; **Check now** in Settings → Updates asks at once. When a newer release is out, the bar's list shows a blue **↑ <version>** button, the tray menu an **Update available: <version>…** item and its tooltip a line, all leading to Settings → Updates: **Download** opens this OS's zip on GitHub, **What's new** the release notes, and **Skip this version** hides the button and the menu item until a newer release than that one (`skipped_version`). Nothing is downloaded or installed by the widget; to update, replace it as described under Install. The pill, the tray badge and its blinking stay for sessions only. A failed check (offline, rate-limited) is tried again an hour later, and Settings shows the error and when a check last worked.
- **Settings** (`%APPDATA%\nuff-pulse\settings.toml`, on macOS `~/Library/Application Support/nuff-pulse/settings.toml`, edited in the app window): update check (on by default; `check_updates`, `skipped_version`), hotkey, cost on the bar (on by default; `bar_cost`), zoom, extra roots (folders read besides the defaults, optionally polled; kind `claude`, `copilot`, `freehand` or `pulse`), context window per model-name prefix. Start with Windows adds or removes an `HKCU\…\Run` entry; it is off by default.
- **WSL**: the `~/.claude`, `~/.copilot`, `~/.freehand` and `~/.nuff-pulse` folders of each *running* distro are read through `\\wsl.localhost\<distro>\` and polled every 5 s; the list of running distros is refreshed every 30 s. Stopped distros are never started.

Only one widget runs per Windows session; starting it again shows the bar.

For checking the core against real sessions, the binary can also print what it sees:

```powershell
cargo run --release -- --dump
```

```powershell
cargo run --release -- --watch
```

`nuff-pulse --version` prints the version, and `nuff-pulse --check-update` asks GitHub for the newest release and prints what the widget's update check would find.

## What it reads

| Source | Files |
| ------ | ----- |
| Claude Code | `~/.claude/projects/<enc-cwd>/<id>.jsonl` (transcripts), `~/.claude/sessions/<pid>.json` (status) — `CLAUDE_CONFIG_DIR` is honoured |
| GitHub Copilot (CLI, app, VS Code Agent Host) | `~/.copilot/session-state/<id>/events.jsonl`, `workspace.yaml`, `inuse.<pid>.hold` — `COPILOT_HOME` is honoured |
| FreeHand | `~/.freehand/sessions/<id>/session.json`, `config.json`, `task.md` (headless runs), `.state/meta.json` and `log/journal.jsonl` — `FREEHAND_HOME` is honoured. Only session folders changed since the start of the day (or in the last 2 h) are looked into; command outputs and `transcript.json` are not read |
| Hook plugins | `~/.nuff-pulse/sessions/<runtime>-<id>.hooks.jsonl`, written by the `nuff-pulse-cc` and `nuff-pulse-copilot` plugins, and `claude-<id>.cost.json`, written by `nuff-pulse-cc`; the plugins document the formats |

The widget works without the hook plugins, with less precise state: Done is then inferred from the log and its alert waits 3 s for further activity.

Copilot startup-only logs are not listed until a main-thread message arrives. Hooks alone can identify a session, but if a parent log identifies the hook ID as a subagent, Pulse hides that separate row even after the subagent finishes. When a host deletes a previously read event log (for example, after a temporary title-generation request), its cached row disappears from both windows; hook files cannot keep that deleted session on the list. A recreated event log is read again.

A FreeHand session is listed from its first message (a headless `freehand -p` run: from its first model call). Its state is exact without a plugin: the journal says Working, the running command, a stopped turn (Done) and errors, and `meta.json` says when a turn ended (`idle` after Working is Done; `context_full`, `error`, `stopped_max_cost` and the other stops are Error). FreeHand's turn counter, not file times, tells whether `meta.json` is newer than the last message. FreeHand leaves no process facts on disk, so a FreeHand session leaves the bar 2 hours after its last activity and has no Focus window. A session moved to FreeHand's trash or deleted disappears from both windows.

Where the figures come from:

| Figure | Claude Code | GitHub Copilot | FreeHand |
| ------ | ----------- | -------------- | -------- |
| Context size | the last main-thread response's `usage` in the transcript: `input_tokens` + `cache_read_input_tokens` + `cache_creation_input_tokens` | the last main-thread `session.usage_record`'s `usage.inputTokens` in `events.jsonl` | `meta.json` `last_context_tokens` (the input tokens of the last request) |
| Context window | the settings' entry for the longest matching model-name prefix; else 1M when the model name has `[1m]`; else unknown | the settings' entry; else `usage.maxPromptTokens` from the same record | the settings' entry; else `config.json` `context_window` |
| Cost | the Cost File while the session runs; else the transcript's `cost-state` record (`totalCostUSD`), saved when Claude Code exits | `session.usage_record` `copilotUsage.totalNanoAiu`, subagents included, reconciled with `session.usage_checkpoint` and `session.shutdown` | `meta.json` `cost_usd`, when `cost_known` |
| Cache countdown | the last response's time plus the TTL of the last cache write: 1 h or 5 min, by its `cache_creation` breakdown (`ephemeral_1h_input_tokens`, `ephemeral_5m_input_tokens`); `unknown` until a response states one | `cacheExpiresAt` of the last `session.usage_record` or the newer `session.usage_checkpoint`; else the last request's time plus the checkpoint's `cacheTtlSeconds`; else `unknown` | the last main call's `cache_expires_at`; otherwise for Anthropic, five minutes from the estimated request start (`ts` minus `latency_s`) or a later successful keepalive; otherwise `unknown` after a main call |
| Workspace | the transcript's `cwd`, else the hook file's, else the status file's | `events.jsonl`'s `cwd`, else `workspace.yaml`'s, else the hook file's | `session.json` `cwd` |

Context turns amber at 60 % of the window or 250k tokens, red at 80 % or 350k; with the window unknown, only the token counts apply. The cache turns amber with 15 min left, red when cold. An unknown cache shows as `unknown` in the app window and `?` on the bar.

FreeHand shows no cache after compaction or when the configured model differs from the last main request's model, until another main request establishes the new cache status. Pulse does not guess a lifetime for Copilot GPT or OpenAI when they report none.

A Claude session that ends its turn while subagents or shell commands it sent to the background still run stays Working (“Waiting for subagents”, “Waiting for 2 background commands”), whatever the status file and hooks say: the transcript tells it when each one reports back or is stopped. A background command that never finishes, such as a dev server, keeps the session Working until it is stopped, or until 2 hours pass without activity.

It only reads session files, except for deleting hook files of sessions that ended more than 24 hours ago (or that were untouched for 7 days).

Its only network request is the update check: an HTTPS `GET` of `https://api.github.com/repos/filip-be/nuff-plugin/releases` through the system's `curl` (`%SystemRoot%\System32\curl.exe`, built into Windows 10 1803 and later; `/usr/bin/curl` on macOS), with the user agent `nuff-pulse/<version>` and nothing else about you or your sessions. Only releases tagged `apps/nuff-pulse/v<version>` count; drafts and pre-releases are ignored. Untick **Check for updates** and it is made only when you click **Check now**.

## Resources

Measured with `tools/measure.ps1` on a Windows 11 machine with Intel integrated graphics (8 logical cores), release build:

| | Private memory | CPU (one core) |
| --- | --- | --- |
| No sessions (`-Idle`), WSL distro running | 75 MB | 0.3 % |
| ~20 sessions of the day, one working, bar as a list | 87 MB | 1.4 % (the ring turns 4 times a second) |
| Same, app window open | 90 MB | 1.2 % |

The exe is 4.6 MB. Most of the memory is the graphics driver's: the widget draws with OpenGL, and on this machine its OpenGL contexts alone take about 65 MB; reading and tracking the sessions takes about 7 MB (`nuff-pulse --watch`). The app window is created once, hidden, and shown on demand: destroying and recreating it leaked about 5 MB of driver memory per cycle. While idle the widget wakes every half second to check its files and every 5 s to list the folders of running WSL distros, which is most of its idle CPU.

## Development

```powershell
cargo test
```

```powershell
cargo clippy --all-targets -- -D warnings
```

The icon is drawn in code (`src/icon.rs`): the tray and the windows draw it at run time, and `build.rs` embeds it in the exe for Explorer, the taskbar and Task Manager (MSVC builds only; it writes a compiled resource file, so no resource compiler is needed). `docs/icon.png` is its 128 px render.

Test fixtures in `tests/fixtures/` are sanitized real sessions: `tools/probe.py --fixtures` (Claude) and `tools/fixtures_copilot.py` (Copilot) write them with text replaced by `<str:N>`, ids remapped and times shifted. `tools/fixtures_freehand.py <FreeHand checkout>` runs FreeHand against its own test fake of the model service (Linux or macOS) and writes `tests/fixtures/freehand/` with free text replaced by `<str:N>`.

```powershell
pwsh tools/measure.ps1 -Idle
```

`tools/measure.ps1` stops a running widget, starts the release build and reports its private memory, CPU and exe size (`-App` opens the app window; `-Idle` starts it with empty home and settings folders, so only running WSL distros are read: stop their agents, or the distros, for a no-session figure).

The macOS app bundle is built on a Mac with the Rust targets `aarch64-apple-darwin` and `x86_64-apple-darwin`:

```sh
macos/bundle.sh
```

It writes `dist/nuff-pulse-<version>-macos-universal.zip` (and its `.sha256`): `nuff-pulse.app` with one binary for both architectures, `macos/Info.plist`, an icon made by `examples/iconset.rs` (the same drawing as the tray icon) and an ad-hoc signature, plus the README, CHANGELOG and licence. The macOS shell parts are `src/desktop_mac.rs` and `src/shell_mac.rs`, with the same functions as the Windows `src/desktop.rs` and `src/shell.rs`.

## Releasing

CI (`.github/workflows/nuff-pulse.yml`) checks formatting (`cargo fmt --check`) and runs the tests, clippy and a release build on Windows and on macOS on every change to the widget or its hook plugins, and keeps the builds for 14 days as the run's artifacts `nuff-pulse-exe` and `nuff-pulse-macos`. To release:

1. Set `version` in `Cargo.toml`, run `cargo build` so `Cargo.lock` follows, rename `## Unreleased` in `CHANGELOG.md` to `## <version>` and commit all three. CI builds with `--locked` and the release job needs that CHANGELOG section, so a tag without them fails before anything is published.
2. Push a tag `apps/nuff-pulse/v<version>`. CI checks that the tag matches `Cargo.toml`, builds the exe and the app bundle and publishes a GitHub release with `nuff-pulse-<version>-windows-x64.zip` (exe, README, CHANGELOG, licence), `nuff-pulse-<version>-macos-universal.zip` (app bundle, README, CHANGELOG, licence), their SHA-256 files and the CHANGELOG section as notes.
