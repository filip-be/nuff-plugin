//! Sessions and their reduced state.
//!
//! Each session has up to three state sources, each keeping only its newest
//! signal: the log (transcript, events.jsonl or FreeHand's journal), a status
//! (Claude's status file or FreeHand's `meta.json`) and the hook lines. The reducer orders them by timestamp and folds them, so the
//! newest wins, with one rule: a status `idle` after Working or Needs you
//! means the turn stopped (Done), except while Claude background agents or
//! shell commands still run (Working). A failed liveness check ends the session.

use crate::claude::{self, ClaudeLog, ClaudeStatus};
use crate::copilot::{self, CopilotLog, LockProcess, PROVISIONAL_DONE_DELAY, Workspace};
use crate::freehand::{self, FreehandLog};
use crate::pulse::{HookState, LiveCost};
use crate::util;
use std::collections::{HashMap, HashSet, VecDeque};

/// A session counts as active this long after its last write or hook event.
pub const ACTIVE_WINDOW: f64 = 2.0 * 3600.0;
/// "Cache expiring" overlay threshold.
pub const CACHE_EXPIRING: f64 = 5.0 * 60.0;
const HISTORY: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Runtime {
    Claude,
    Copilot,
    Freehand,
}

impl Runtime {
    pub fn as_str(self) -> &'static str {
        match self {
            Runtime::Claude => "claude",
            Runtime::Copilot => "copilot",
            Runtime::Freehand => "freehand",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// Nothing running and nothing to report.
    Idle,
    Working,
    NeedsYou,
    Done,
    Error,
    Ended,
}

/// One state observation.
#[derive(Debug, Clone, PartialEq)]
pub struct Sig {
    pub t: f64,
    pub state: State,
    pub reason: Option<String>,
    pub detail: Option<String>,
    /// A Done inferred from disk only; its alert waits a few seconds.
    pub provisional: bool,
}

/// Where a session runs: on this machine (Windows or macOS), or in a WSL
/// distro. WSL sessions are told apart by distro, never by pid.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Origin {
    Local,
    Wsl(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionKey {
    pub runtime: Runtime,
    pub origin: Origin,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Liveness {
    #[default]
    Unknown,
    Live,
    NotLive,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    pub claude: Option<ClaudeLog>,
    pub copilot: Option<CopilotLog>,
    pub workspace: Option<Workspace>,
    pub status: Option<ClaudeStatus>,
    pub hooks: HookState,
    /// Claude: the running cost nuff-pulse-cc's Cost File reports.
    pub live_cost: Option<LiveCost>,
    /// The Cost File `live_cost` was read from.
    pub live_cost_path: Option<std::path::PathBuf>,
    pub live: Liveness,
    pub live_t: f64,
    /// Copilot: pid of the live `inuse.<pid>.hold` and its process.
    pub lock_pid: Option<u32>,
    pub lock: Option<LockProcess>,
    /// Creation time of `lock_pid`.
    pub lock_started: Option<f64>,
    pub acked_t: f64,
    /// When the user hid the session from the bar; it comes back with its
    /// next activity.
    pub hidden_t: Option<f64>,
    pub history: VecDeque<(f64, State)>,
    /// Modification time of the session's log when last read.
    pub log_mtime: Option<f64>,
    /// When the session's process started another session (Claude `/clear`).
    pub cleared_t: Option<f64>,
    /// None of the session's files is read any more (its root was removed
    /// or its WSL distro stopped).
    pub root_gone: bool,
    /// A previously read Copilot event log was deleted by its host.
    pub copilot_log_missing: bool,
    /// FreeHand: the journal, `session.json`, `config.json`, `meta.json`
    /// and the text of `task.md` (headless runs).
    pub freehand: Option<FreehandLog>,
    pub freehand_info: Option<freehand::Info>,
    pub freehand_config: Option<freehand::Config>,
    pub freehand_meta: Option<freehand::Meta>,
    pub freehand_task: Option<String>,
    /// A previously read FreeHand session folder was deleted.
    pub freehand_missing: bool,
}

impl Session {
    pub fn log_sig(&self) -> Option<&Sig> {
        self.claude
            .as_ref()
            .and_then(|c| c.sig.as_ref())
            .or(self.copilot.as_ref().and_then(|c| c.sig.as_ref()))
            .or(self.freehand.as_ref().and_then(|c| c.sig.as_ref()))
    }

    /// The reduced state, `None` before any signal.
    pub fn reduce(&self) -> Option<Sig> {
        const LOG: u8 = 0;
        const STATUS: u8 = 1;
        const HOOK: u8 = 2;
        let mut sigs: Vec<(u8, Sig)> = Vec::new();
        if let Some(s) = self.log_sig() {
            sigs.push((LOG, s.clone()));
        }
        if let Some(s) = self.status.as_ref().and_then(ClaudeStatus::sig) {
            sigs.push((STATUS, s));
        }
        // FreeHand's `meta.json` is a status too: `idle` after Working ends
        // the turn.
        if let (Some(m), Some(l)) = (&self.freehand_meta, &self.freehand)
            && let Some(s) = m.sig(l)
        {
            sigs.push((STATUS, s));
        }
        if let Some(s) = &self.hooks.sig {
            sigs.push((HOOK, s.clone()));
        }
        sigs.sort_by(|a, b| a.1.t.total_cmp(&b.1.t).then(a.0.cmp(&b.0)));
        let mut cur: Option<Sig> = None;
        for (src, s) in sigs {
            let next = if src == STATUS && s.state == State::Idle {
                match &cur {
                    Some(c) if matches!(c.state, State::Working | State::NeedsYou) => Sig {
                        t: s.t,
                        state: State::Done,
                        reason: None,
                        detail: None,
                        provisional: false,
                    },
                    Some(c) => c.clone(),
                    None => s,
                }
            } else {
                s
            };
            // Same state without its own reason keeps the earlier details.
            cur = Some(match cur {
                Some(c)
                    if c.state == next.state && next.reason.is_none() && next.detail.is_none() =>
                {
                    Sig {
                        t: next.t,
                        provisional: next.provisional && c.provisional,
                        ..c
                    }
                }
                _ => next,
            });
        }
        // Claude ends its turn (status `idle`, Stop hook `done`) while agents
        // or shell commands it sent to the background still run; it wakes
        // when they report.
        if let Some(c) = &cur
            && c.state == State::Done
            && self.claude.as_ref().is_some_and(|l| l.background() > 0)
        {
            cur = Some(Sig {
                t: c.t,
                state: State::Working,
                reason: Some(claude::WAITING_REASON.into()),
                detail: None,
                provisional: false,
            });
        }
        if let Some(c) = self.cleared_t
            && cur
                .as_ref()
                .is_none_or(|x| x.t <= c && x.state != State::Ended)
        {
            cur = Some(Sig {
                t: c,
                state: State::Ended,
                reason: Some("cleared".into()),
                detail: None,
                provisional: false,
            });
        }
        if self.live == Liveness::NotLive && cur.as_ref().is_none_or(|c| c.state != State::Ended) {
            let t = cur.as_ref().map_or(self.live_t, |c| c.t.max(self.live_t));
            cur = Some(Sig {
                t,
                state: State::Ended,
                reason: Some("not_live".into()),
                detail: None,
                provisional: false,
            });
        }
        cur
    }

    /// Records a state change in the history.
    pub fn note_state(&mut self) {
        let Some(sig) = self.reduce() else { return };
        if self.history.back().is_none_or(|(_, s)| *s != sig.state) {
            self.history.push_back((sig.t, sig.state));
            while self.history.len() > HISTORY {
                self.history.pop_front();
            }
        }
    }

    /// Newest log write (record time or file modification time), status
    /// update or hook line.
    pub fn last_activity(&self) -> f64 {
        [
            self.log_mtime,
            self.claude.as_ref().and_then(|c| c.last_write_t),
            self.copilot.as_ref().and_then(|c| c.last_write_t),
            self.freehand.as_ref().and_then(|c| c.last_write_t),
            self.freehand_meta.as_ref().map(|m| m.mtime),
            self.hooks.last_t,
            self.status.as_ref().and_then(|s| s.status_t),
        ]
        .into_iter()
        .flatten()
        .fold(0.0, f64::max)
    }
}

/// What the UI shows for a session's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Display {
    Working,
    NeedsYou,
    Done,
    Error,
    Idle,
    Ended,
}

impl Display {
    pub fn label(self) -> &'static str {
        match self {
            Display::Working => "Working",
            Display::NeedsYou => "Needs you",
            Display::Done => "Done",
            Display::Error => "Error",
            Display::Idle => "Idle",
            Display::Ended => "Ended",
        }
    }

    /// Lower sorts first.
    fn urgency(self, alert: bool) -> u8 {
        match (self, alert) {
            (Display::NeedsYou, true) => 0,
            (Display::Error, true) => 1,
            (Display::Done, true) => 2,
            (Display::NeedsYou, false) => 3,
            (Display::Working, _) => 4,
            (Display::Error, false) => 5,
            (Display::Done, false) | (Display::Idle, _) => 6,
            (Display::Ended, _) => 7,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Amber,
    Red,
}

/// Context: amber ≥ 60 % (or ≥ 250k), red ≥ 80 % (or ≥ 350k).
pub fn context_level(tokens: u64, window: Option<u64>) -> Level {
    let pct = window
        .filter(|w| *w > 0)
        .map(|w| tokens as f64 / w as f64)
        .unwrap_or(0.0);
    if pct >= 0.8 || tokens >= 350_000 {
        Level::Red
    } else if pct >= 0.6 || tokens >= 250_000 {
        Level::Amber
    } else {
        Level::Ok
    }
}

/// Cache: green > 15 min left, amber ≤ 15 min, red when cold.
pub fn cache_level(remaining: f64) -> Level {
    if remaining <= 0.0 {
        Level::Red
    } else if remaining <= 15.0 * 60.0 {
        Level::Amber
    } else {
        Level::Ok
    }
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Model-name prefix → context window, tokens; the longest prefix wins.
    pub context_windows: Vec<(String, u64)>,
}

impl Config {
    pub fn context_window(&self, model: Option<&str>, reported: Option<u64>) -> Option<u64> {
        let m = model.unwrap_or("");
        let configured = self
            .context_windows
            .iter()
            .filter(|(p, _)| !m.is_empty() && m.starts_with(p.as_str()))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, w)| *w);
        configured.or(reported).or_else(|| builtin_window(m))
    }
}

/// Only windows the model name itself states. Claude transcripts do not
/// record the window, and current Claude models run past 200k, so unknown
/// windows fall back to the absolute thresholds (250k / 350k) unless the
/// settings name one.
fn builtin_window(model: &str) -> Option<u64> {
    model.contains("[1m]").then_some(1_000_000)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cost {
    /// Claude: list-price total, live from nuff-pulse-cc's Cost File, else
    /// as of the last exit (`cost-state.totalCostUSD`).
    pub usd: Option<f64>,
    /// Copilot: GitHub AI credits used, in billionths of a credit
    /// (`totalNanoAiu`). One AI credit is billed at $0.01.
    pub nano_aiu: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub key: SessionKey,
    pub label: String,
    pub title: String,
    pub workspace: String,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub state: Display,
    pub alert: bool,
    pub reason: Option<String>,
    pub detail: Option<String>,
    pub state_since: f64,
    pub activity: Option<String>,
    pub subagents: usize,
    pub context: Option<u64>,
    pub context_window: Option<u64>,
    pub context_approx: bool,
    pub context_level: Level,
    pub cache_expires: Option<f64>,
    pub cache_level: Option<Level>,
    /// Cache lifetime of the current model, seconds.
    pub cache_ttl: Option<f64>,
    pub cache_expiring: bool,
    /// A request was made but its cache state could not be read.
    pub cache_unknown: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub cost: Cost,
    pub last_prompt: Option<String>,
    pub permission_mode: Option<String>,
    /// Shown in the bar: not ended, active within the last 2 h and not
    /// hidden.
    pub active: bool,
    /// Would be on the bar, but the user hid it and it has had no activity
    /// since.
    pub hidden: bool,
    pub last_activity: f64,
    pub history: Vec<(f64, State)>,
    pub resume_command: String,
    /// Process to start the focus walk from (Windows sessions only).
    pub focus_pid: Option<u32>,
    /// Creation time of `focus_pid` when known, so a reused pid is not
    /// followed.
    pub focus_started: Option<f64>,
}

#[derive(Debug, Default)]
pub struct Model {
    pub sessions: HashMap<SessionKey, Session>,
    pub config: Config,
}

impl Model {
    pub fn session(&mut self, key: SessionKey) -> &mut Session {
        self.sessions.entry(key).or_default()
    }

    /// Clears the alert of a session (row clicked).
    pub fn acknowledge(&mut self, key: &SessionKey, now: f64) {
        if let Some(s) = self.sessions.get_mut(key) {
            s.acked_t = now;
        }
    }

    /// Hides a session from the bar until its next activity (and clears
    /// its alert).
    pub fn hide(&mut self, key: &SessionKey, now: f64) {
        if let Some(s) = self.sessions.get_mut(key) {
            s.hidden_t = Some(now);
            s.acked_t = now;
        }
    }

    /// Shows a hidden session on the bar again.
    pub fn unhide(&mut self, key: &SessionKey) {
        if let Some(s) = self.sessions.get_mut(key) {
            s.hidden_t = None;
        }
    }

    /// Drops sessions with no activity since `keep_since` that are not active.
    pub fn prune(&mut self, now: f64, keep_since: f64) {
        self.sessions.retain(|_, s| {
            let last = s.last_activity();
            last >= keep_since
                || (now - last < ACTIVE_WINDOW
                    && s.reduce().is_none_or(|x| x.state != State::Ended))
        });
    }

    /// Rows of active sessions and of sessions active since `today`, most
    /// urgent first.
    pub fn rows(&self, now: f64, today: f64) -> Vec<Row> {
        // Copilot can emit hooks under a subagent's ID instead of the parent's.
        let subagents: HashSet<_> = self
            .sessions
            .iter()
            .filter_map(|(k, s)| Some((&k.origin, s.copilot.as_ref()?)))
            .flat_map(|(origin, log)| log.subagent_ids.iter().map(move |id| (origin, id)))
            .collect();
        let mut rows: Vec<Row> = self
            .sessions
            .iter()
            // A status file alone (a Claude process with no transcript or
            // hook line yet) is not activity.
            .filter(|(_, s)| {
                s.claude.is_some()
                    || s.copilot.is_some()
                    || s.freehand.is_some()
                    || s.hooks.last_t.is_some()
            })
            .filter(|(k, s)| {
                k.runtime != Runtime::Copilot
                    || (!s.copilot_log_missing
                        && s.copilot.as_ref().map_or_else(
                            || !subagents.contains(&(&k.origin, &k.id)),
                            |l| l.has_conversation,
                        ))
            })
            // FreeHand creates the folder when it starts, before any message.
            .filter(|(k, s)| {
                k.runtime != Runtime::Freehand
                    || (!s.freehand_missing
                        && s.freehand.as_ref().is_some_and(|l| l.has_conversation))
            })
            .map(|(k, s)| self.row(k, s, now))
            .filter(|r| r.active || r.hidden || r.last_activity >= today)
            .collect();
        rows.sort_by(|a, b| {
            a.state
                .urgency(a.alert)
                .cmp(&b.state.urgency(b.alert))
                .then(b.last_activity.total_cmp(&a.last_activity))
                .then(a.key.cmp(&b.key))
        });
        rows
    }

    pub fn row(&self, key: &SessionKey, s: &Session, now: f64) -> Row {
        let sig = s.reduce();
        let raw = sig.as_ref().map_or(State::Idle, |x| x.state);
        let since = sig.as_ref().map_or(0.0, |x| x.t);
        let unacked = since > s.acked_t;
        let (state, alert) = match raw {
            State::Idle => (Display::Idle, false),
            State::Working => (Display::Working, false),
            State::NeedsYou => (Display::NeedsYou, unacked),
            State::Error => (Display::Error, unacked),
            State::Ended => (Display::Ended, false),
            State::Done if !unacked => (Display::Idle, false),
            State::Done => {
                let provisional = sig.as_ref().is_some_and(|x| x.provisional);
                (
                    Display::Done,
                    !provisional || now - since >= PROVISIONAL_DONE_DELAY,
                )
            }
        };
        let last_activity = s.last_activity();
        let live = raw != State::Ended && now - last_activity < ACTIVE_WINDOW;
        // Hidden by the user, with nothing new since.
        let hidden = live && s.hidden_t.is_some_and(|h| last_activity <= h);
        let active = live && !hidden;
        // Sessions that left the bar raise no alert, and after 2 h without
        // activity a session counts as ended whatever it said last.
        let alert = alert && active;
        let state = if live { state } else { Display::Ended };
        let wsl = matches!(key.origin, Origin::Wsl(_));

        let mut r = Row {
            key: key.clone(),
            label: String::new(),
            title: String::new(),
            workspace: String::new(),
            cwd: None,
            branch: None,
            state,
            alert,
            reason: sig.as_ref().and_then(|x| x.reason.clone()),
            detail: sig.as_ref().and_then(|x| x.detail.clone()),
            state_since: since,
            activity: None,
            subagents: 0,
            context: None,
            context_window: None,
            context_approx: false,
            context_level: Level::Ok,
            cache_expires: None,
            cache_level: None,
            cache_ttl: None,
            cache_expiring: false,
            cache_unknown: false,
            model: None,
            effort: None,
            cost: Cost::default(),
            last_prompt: None,
            permission_mode: None,
            active,
            hidden,
            last_activity,
            history: s.history.iter().copied().collect(),
            resume_command: String::new(),
            focus_pid: None,
            focus_started: None,
        };

        match key.runtime {
            Runtime::Claude => {
                let log = s.claude.as_ref();
                let entry = log
                    .and_then(|l| l.entrypoint.as_deref())
                    .or(s.status.as_ref().and_then(|x| x.entrypoint.as_deref()));
                r.label = claude::label(entry).to_string();
                r.title = log
                    .and_then(ClaudeLog::title)
                    .map(str::to_string)
                    .or(s.status.as_ref().and_then(|x| x.name.clone()))
                    .or(log.and_then(|l| l.first_prompt.clone()))
                    .unwrap_or_default();
                r.cwd = log
                    .and_then(|l| l.cwd.clone())
                    .or(s.hooks.cwd.clone())
                    .or(s.status.as_ref().and_then(|x| x.cwd.clone()));
                if let Some(l) = log {
                    r.branch = l.git_branch.clone();
                    let waiting = l
                        .waiting_on()
                        .filter(|_| r.reason.as_deref() == Some(claude::WAITING_REASON));
                    r.activity = match (l.open_activity(), waiting) {
                        (None, Some(w)) => Some(format!("Waiting for {w}")),
                        (open, _) => open.map(str::to_string).or(l.activity.clone()),
                    };
                    r.subagents = l.subagents();
                    r.context = l.context_tokens;
                    r.model = l.model.clone();
                    r.effort = l.effort.clone();
                    r.cost.usd = l.cost_usd;
                    r.last_prompt = l.last_prompt.clone();
                    r.permission_mode = l.permission_mode.clone();
                    r.cache_expires = l.cache_expires();
                    r.cache_ttl = l.last_request_t.and(l.cache_ttl);
                    r.cache_unknown = l.cache_unknown();
                }
                // The Cost File (while the session runs) and `cost-state` (at
                // each exit) count the same total, which never goes down within
                // a session: the larger is the newer.
                // $0, written at a session's start, shows no cost.
                let live = s.live_cost.map(|c| c.usd).filter(|usd| *usd > 0.0);
                r.cost.usd = match (r.cost.usd, live) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                r.context_window = self.config.context_window(r.model.as_deref(), None);
                r.resume_command = format!("claude --resume {}", key.id);
                if !wsl {
                    let host = s.hooks.host.as_ref().filter(|h| h.agent_pid.is_some());
                    (r.focus_pid, r.focus_started) = match (host, s.status.as_ref()) {
                        (Some(h), _) => (h.agent_pid, h.agent_started),
                        (None, Some(st)) => (Some(st.pid), st.proc_start),
                        (None, None) => (None, None),
                    };
                }
            }
            Runtime::Copilot => {
                let log = s.copilot.as_ref();
                let ws = s.workspace.as_ref();
                r.label = copilot::label(
                    ws.and_then(|w| w.client_name.as_deref()),
                    s.lock.as_ref(),
                    wsl,
                )
                .to_string();
                r.title = ws
                    .and_then(|w| w.name.clone())
                    .or(log.and_then(|l| l.first_prompt.clone()))
                    .unwrap_or_default();
                r.cwd = log
                    .and_then(|l| l.cwd.clone())
                    .or(ws.and_then(|w| w.cwd.clone()))
                    .or(s.hooks.cwd.clone());
                r.branch = log
                    .and_then(|l| l.branch.clone())
                    .or(ws.and_then(|w| w.branch.clone()));
                if let Some(l) = log {
                    r.activity = l.activity().map(str::to_string);
                    r.subagents = l.subagents();
                    r.context = l.context_tokens;
                    r.context_approx = l.context_approx;
                    r.model = l.model.clone();
                    r.effort = l.effort.clone();
                    r.cost.nano_aiu = l.nano_aiu();
                    r.last_prompt = l.last_prompt.clone();
                    r.permission_mode = l.permission_mode.clone();
                    r.cache_expires = l.cache_expires();
                    r.cache_ttl = l.cache_ttl();
                    r.cache_unknown = l.cache_unknown();
                }
                r.context_window = self
                    .config
                    .context_window(r.model.as_deref(), log.and_then(|l| l.max_prompt_tokens));
                r.resume_command = format!("copilot --resume {}", key.id);
                if !wsl {
                    r.focus_pid = s.lock_pid;
                    r.focus_started = s.lock_started;
                }
            }
            Runtime::Freehand => {
                let log = s.freehand.as_ref();
                let info = s.freehand_info.as_ref();
                let cfg = s.freehand_config.as_ref();
                let meta = s.freehand_meta.as_ref();
                let task = s.freehand_task.as_deref();
                r.label = freehand::label().to_string();
                r.title = info
                    .and_then(|i| i.title.clone())
                    .or(log.and_then(|l| l.first_prompt.clone()))
                    .or(task.map(|t| util::short(t, 60)))
                    .unwrap_or_default();
                r.cwd = info.and_then(|i| i.cwd.clone());
                if let Some(l) = log {
                    r.activity = l.activity().map(str::to_string);
                    r.last_prompt = l.last_prompt.clone();
                    r.model = l.model.clone();
                    match l.cache(cfg) {
                        Some(freehand::Cache::Exact(expires)) => r.cache_expires = Some(expires),
                        Some(freehand::Cache::Estimated(expires)) => {
                            r.cache_expires = Some(expires);
                            r.cache_ttl = Some(freehand::ANTHROPIC_CACHE_TTL);
                        }
                        Some(freehand::Cache::Unknown) => r.cache_unknown = true,
                        None => {}
                    }
                }
                if r.last_prompt.is_none() {
                    r.last_prompt = task.map(|t| util::short(t, 200));
                }
                if r.model.is_none() {
                    r.model = cfg.and_then(|c| c.model.clone());
                }
                r.effort = cfg.and_then(|c| c.reasoning_effort.clone());
                if let Some(m) = meta {
                    r.context = m.last_context_tokens.filter(|&n| n > 0);
                    r.cost.usd = m.cost_usd.filter(|_| m.cost_known);
                    r.cost.nano_aiu = m.nano_aiu;
                }
                r.context_window = self
                    .config
                    .context_window(r.model.as_deref(), cfg.and_then(|c| c.context_window));
                r.resume_command = format!("freehand --resume {}", key.id);
            }
        }
        r.workspace = r.cwd.as_deref().map(util::folder_name).unwrap_or_default();
        if r.title.is_empty() {
            r.title = if r.workspace.is_empty() {
                key.id.chars().take(8).collect()
            } else {
                r.workspace.clone()
            };
        }
        if let Some(c) = r.context {
            r.context_level = context_level(c, r.context_window);
        }
        if let Some(exp) = r.cache_expires {
            let left = exp - now;
            r.cache_level = Some(cache_level(left));
            r.cache_expiring = matches!(raw, State::Done) && left > 0.0 && left <= CACHE_EXPIRING;
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse;

    fn sig(t: f64, state: State) -> Sig {
        Sig {
            t,
            state,
            reason: None,
            detail: None,
            provisional: false,
        }
    }

    fn hook_line(t: f64, state: &str, reason: &str) -> pulse::PulseLine {
        pulse::parse_line(&format!(
            r#"{{"v":1,"t":{t},"runtime":"claude","session_id":"s","state":"{state}","reason":"{reason}","host":{{"os":"windows","agent_pid":42}}}}"#
        ))
        .unwrap()
    }

    fn status(t: f64, st: &str) -> ClaudeStatus {
        ClaudeStatus {
            pid: 7,
            session_id: "s".into(),
            cwd: None,
            entrypoint: Some("cli".into()),
            name: None,
            status: Some(st.into()),
            status_t: Some(t),
            proc_start: None,
        }
    }

    fn claude_session() -> Session {
        let mut log = ClaudeLog::new();
        log.sig = Some(sig(10.0, State::Working));
        log.last_write_t = Some(10.0);
        Session {
            claude: Some(log),
            ..Default::default()
        }
    }

    #[test]
    fn newest_source_wins() {
        let mut s = claude_session();
        s.hooks
            .apply(&hook_line(20.0, "needs_you", "permission_prompt"));
        assert_eq!(s.reduce().unwrap().state, State::NeedsYou);
        // The user approves: the status file turns busy at once.
        s.status = Some(status(25.0, "busy"));
        assert_eq!(s.reduce().unwrap().state, State::Working);
        s.hooks.apply(&hook_line(30.0, "done", ""));
        assert_eq!(s.reduce().unwrap().state, State::Done);
        // A transcript write older than the hook does not reopen the turn.
        s.claude.as_mut().unwrap().sig = Some(sig(29.0, State::Working));
        assert_eq!(s.reduce().unwrap().state, State::Done);
    }

    #[test]
    fn status_waiting_and_idle() {
        let mut s = claude_session();
        s.status = Some(status(20.0, "waiting"));
        assert_eq!(s.reduce().unwrap().state, State::NeedsYou);
        // Denied: idle right after waiting ends the turn.
        s.status = Some(status(21.0, "idle"));
        assert_eq!(s.reduce().unwrap().state, State::Done);
        // Idle after Done stays Done; idle on a fresh session is Idle.
        let fresh = Session {
            status: Some(status(1.0, "idle")),
            ..Default::default()
        };
        assert_eq!(fresh.reduce().unwrap().state, State::Idle);
    }

    #[test]
    fn background_agents_hold_working() {
        let mut s = claude_session();
        let log = s.claude.as_mut().unwrap();
        log.apply_line(r#"{"type":"user","timestamp":"2025-11-24T16:00:00Z","toolUseResult":{"status":"async_launched","agentId":"a1"},"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"launched"}]}}"#);
        let launched = log.sig.as_ref().unwrap().t;
        // The turn ends: the Stop hook says done and the status file idle.
        s.hooks.apply(&hook_line(launched + 1.0, "done", ""));
        s.status = Some(status(launched + 2.0, "idle"));
        let sig = s.reduce().unwrap();
        assert_eq!(
            (sig.state, sig.reason.as_deref()),
            (State::Working, Some(claude::WAITING_REASON))
        );
        let row = Model::default().row(&key(), &s, launched + 3.0);
        assert_eq!(row.activity.as_deref(), Some("Waiting for subagents"));
        assert_eq!(row.subagents, 1);
        // The agent reports back and the main agent ends its next turn.
        s.claude.as_mut().unwrap().apply_line(r#"{"type":"queue-operation","operation":"enqueue","timestamp":"2025-11-24T16:00:10Z","content":"<task-notification><task-id>a1</task-id></task-notification>"}"#);
        s.hooks.apply(&hook_line(launched + 20.0, "done", ""));
        assert_eq!(s.reduce().unwrap().state, State::Done);
    }

    #[test]
    fn same_state_keeps_details() {
        let mut s = claude_session();
        s.hooks.apply(&hook_line(20.0, "needs_you", "question"));
        s.status = Some(status(20.5, "waiting"));
        let r = s.reduce().unwrap();
        assert_eq!(
            (r.state, r.reason.as_deref()),
            (State::NeedsYou, Some("question"))
        );
    }

    #[test]
    fn not_live_ends_the_session() {
        let mut s = claude_session();
        s.live = Liveness::NotLive;
        s.live_t = 50.0;
        let r = s.reduce().unwrap();
        assert_eq!((r.state, r.t), (State::Ended, 50.0));
    }

    fn key() -> SessionKey {
        SessionKey {
            runtime: Runtime::Claude,
            origin: Origin::Local,
            id: "s".into(),
        }
    }

    #[test]
    fn alerts_and_acknowledgement() {
        let mut m = Model::default();
        let mut s = claude_session();
        s.hooks.apply(&hook_line(20.0, "done", ""));
        m.sessions.insert(key(), s);
        let r = m.row(&key(), &m.sessions[&key()], 21.0);
        assert_eq!((r.state, r.alert), (Display::Done, true));
        assert_eq!(r.focus_pid, Some(42));
        m.acknowledge(&key(), 22.0);
        let r = m.row(&key(), &m.sessions[&key()], 23.0);
        assert_eq!((r.state, r.alert), (Display::Idle, false));
    }

    #[test]
    fn provisional_done_alerts_after_delay() {
        let mut m = Model::default();
        let mut s = claude_session();
        s.claude.as_mut().unwrap().sig = Some(Sig {
            provisional: true,
            ..sig(20.0, State::Done)
        });
        m.sessions.insert(key(), s);
        assert!(!m.row(&key(), &m.sessions[&key()], 21.0).alert);
        assert!(m.row(&key(), &m.sessions[&key()], 23.5).alert);
    }

    #[test]
    fn activity_window_and_rows() {
        let mut m = Model::default();
        m.sessions.insert(key(), claude_session());
        let now = 10.0 + ACTIVE_WINDOW - 1.0;
        assert!(m.rows(now, 1e12).iter().any(|r| r.active));
        assert!(m.rows(10.0 + ACTIVE_WINDOW + 1.0, 1e12).is_empty());
        // Still listed as one of today's sessions.
        assert_eq!(m.rows(10.0 + ACTIVE_WINDOW + 1.0, 0.0).len(), 1);
    }

    #[test]
    fn hidden_until_next_activity() {
        let mut m = Model::default();
        let mut s = claude_session();
        s.hooks.apply(&hook_line(20.0, "done", ""));
        m.sessions.insert(key(), s);
        m.hide(&key(), 30.0);
        let r = m.row(&key(), &m.sessions[&key()], 31.0);
        assert_eq!(
            (r.active, r.hidden, r.alert, r.state),
            (false, true, false, Display::Idle)
        );
        // Still listed for the app window, even before `today`.
        assert_eq!(m.rows(31.0, 1e12).len(), 1);
        // New activity brings it back, with its alert.
        m.sessions.get_mut(&key()).unwrap().hooks.apply(&hook_line(
            40.0,
            "needs_you",
            "permission_prompt",
        ));
        let r = m.row(&key(), &m.sessions[&key()], 41.0);
        assert_eq!(
            (r.active, r.hidden, r.alert, r.state),
            (true, false, true, Display::NeedsYou)
        );
        // Unhide shows it without new activity.
        m.hide(&key(), 50.0);
        assert!(m.row(&key(), &m.sessions[&key()], 51.0).hidden);
        m.unhide(&key());
        assert!(m.row(&key(), &m.sessions[&key()], 51.0).active);
    }

    #[test]
    fn levels() {
        assert_eq!(context_level(100_000, Some(200_000)), Level::Ok);
        assert_eq!(context_level(120_000, Some(200_000)), Level::Amber);
        assert_eq!(context_level(160_000, Some(200_000)), Level::Red);
        assert_eq!(context_level(249_999, None), Level::Ok);
        assert_eq!(context_level(250_000, None), Level::Amber);
        assert_eq!(context_level(349_999, Some(1_000_000)), Level::Amber);
        assert_eq!(context_level(350_000, Some(1_000_000)), Level::Red);
        assert_eq!(cache_level(16.0 * 60.0), Level::Ok);
        assert_eq!(cache_level(60.0), Level::Amber);
        assert_eq!(cache_level(0.0), Level::Red);
        let cfg = Config {
            context_windows: vec![("claude".into(), 1), ("claude-opus".into(), 2)],
        };
        assert_eq!(cfg.context_window(Some("claude-opus-5"), Some(9)), Some(2));
        assert_eq!(cfg.context_window(Some("gpt-6"), Some(9)), Some(9));
        assert_eq!(
            Config::default().context_window(Some("claude-x"), None),
            None
        );
        assert_eq!(
            Config::default().context_window(Some("claude-opus[1m]"), None),
            Some(1_000_000)
        );
    }
}
