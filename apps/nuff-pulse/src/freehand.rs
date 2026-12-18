//! FreeHand: `$FREEHAND_HOME/sessions/<id>/` (default `~/.freehand`), with
//! `session.json`, `config.json`, `.state/meta.json`, `log/journal.jsonl`
//! and, for headless runs, `task.md`. Every file is read tolerantly.
//!
//! FreeHand counts model steps in `turn`: each journal record carries the
//! value at the time it was written, and `meta.json` is saved at the end of
//! each step with that step's number. A person's message is journaled before
//! the step that answers it, so it carries the previous step's number. That
//! counter, never file times, tells whether `meta.json` describes the last
//! turn in the journal.

use crate::model::{Sig, State};
use crate::util::{self, short};
use serde_json::Value;

/// Statuses that end a turn without anything to report.
const IDLE: &[&str] = &["idle", "replied", "done"];
pub const ANTHROPIC_CACHE_TTL: f64 = 300.0;
pub const CACHE_RECORDS: &[&str] = &["\"kind\": \"model_call\"", "\"kind\": \"cache_keepalive\""];

/// `session.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub cwd: Option<String>,
    pub project: Option<String>,
    /// Set by auto-titling or `/rename`.
    pub title: Option<String>,
    pub created: Option<String>,
    pub interactive: Option<bool>,
}

impl Info {
    /// `None` for a file that is not a JSON object (caught mid-write).
    pub fn parse(text: &str) -> Option<Info> {
        let v: Value = serde_json::from_str(text).ok()?;
        v.is_object().then(|| Info {
            cwd: util::s(&v, "cwd").map(str::to_string),
            project: util::s(&v, "project").map(str::to_string),
            title: util::s(&v, "title")
                .map(|t| short(t, 120))
                .filter(|t| !t.is_empty()),
            created: util::s(&v, "created").map(str::to_string),
            interactive: v.get("interactive").and_then(Value::as_bool),
        })
    }
}

/// `config.json`: the session's model settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub reasoning_effort: Option<String>,
    pub context_window: Option<u64>,
}

impl Config {
    pub fn parse(text: &str) -> Option<Config> {
        let v: Value = serde_json::from_str(text).ok()?;
        v.is_object().then(|| Config {
            model: util::s(&v, "model").map(str::to_string),
            provider: util::s(&v, "provider").map(str::to_string),
            reasoning_effort: util::s(&v, "reasoning_effort").map(str::to_string),
            context_window: util::u(&v, "context_window").filter(|&n| n > 0),
        })
    }
}

/// `.state/meta.json`: the session's counters, saved after every model step
/// and at the end of each turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub status: Option<String>,
    pub turn: u64,
    /// Input tokens of the last request: the context size.
    pub last_context_tokens: Option<u64>,
    /// Running total; meaningful only when `cost_known`.
    pub cost_usd: Option<f64>,
    pub cost_known: bool,
    /// Complete Copilot billing total, in billionths of an AI credit.
    pub nano_aiu: Option<u64>,
    pub finish_summary: Option<String>,
    /// Modification time of the file when read.
    pub mtime: f64,
}

impl Meta {
    pub fn parse(text: &str, mtime: f64) -> Option<Meta> {
        let v: Value = serde_json::from_str(text).ok()?;
        v.is_object().then(|| Meta {
            status: util::s(&v, "status").map(str::to_string),
            turn: util::u(&v, "turn").unwrap_or(0),
            last_context_tokens: util::u(&v, "last_context_tokens"),
            cost_usd: util::f(&v, "cost_usd"),
            // FreeHand reads a missing flag as known.
            cost_known: v.get("cost_known").and_then(Value::as_bool) != Some(false),
            nano_aiu: util::u(&v, "nano_aiu"),
            finish_summary: util::s(&v, "finish_summary").map(|s| short(s, 200)),
            mtime,
        })
    }

    /// The state the meta reports, when it describes the journal's last
    /// turn. `running` gives none (the journal says Working). Dated at the
    /// last turn record, so a rewrite while idle (`/rewind`, a model switch)
    /// never moves it.
    pub fn sig(&self, log: &FreehandLog) -> Option<Sig> {
        let status = self.status.as_deref().filter(|s| *s != "running")?;
        let (turn, user) = log.last_turn?;
        let current = if user {
            self.turn > turn
        } else {
            self.turn >= turn
        };
        if !current {
            return None;
        }
        let (state, reason, detail) = if IDLE.contains(&status) {
            (State::Idle, None, None)
        } else if status == "interrupted" {
            (State::Done, Some("aborted".to_string()), None)
        } else {
            (
                State::Error,
                Some(status.to_string()),
                self.finish_summary.clone(),
            )
        };
        Some(Sig {
            t: log.last_turn_t?,
            state,
            reason,
            detail,
            provisional: false,
        })
    }
}

/// The person's words in a message or `task.md`: FreeHand puts a
/// `<context>…</context>` block (environment, AGENTS.md) before the first
/// message of a session and before a headless task.
pub fn prompt_text(text: &str) -> &str {
    text.rsplit_once("</context>")
        .map_or(text, |(_, rest)| rest)
        .trim()
}

/// `task.md` of a headless run: its text without the context block.
pub fn task_prompt(text: &str) -> Option<String> {
    let t = prompt_text(text);
    (!t.is_empty()).then(|| t.to_string())
}

pub enum Cache {
    Exact(f64),
    Estimated(f64),
    Unknown,
}

#[derive(Debug, Clone)]
struct CacheRequest {
    model: Option<String>,
    expires: Option<f64>,
    completed: Option<f64>,
    estimated_base: Option<f64>,
}

/// What `log/journal.jsonl` tells: prompts, the running command, the model
/// and the state of the current turn.
#[derive(Debug, Clone, Default)]
pub struct FreehandLog {
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    /// A message from the person or a model call (a headless run journals
    /// no message), not just a session folder FreeHand created at start.
    pub has_conversation: bool,
    /// Model of the last call.
    pub model: Option<String>,
    cache_request: Option<CacheRequest>,
    pub last_write_t: Option<f64>,
    /// `ts` of the last turn record.
    pub last_turn_t: Option<f64>,
    /// `turn` of the last turn record, and whether it is a message.
    last_turn: Option<(u64, bool)>,
    pub sig: Option<Sig>,
    /// The tool call still running (calls run one at a time).
    open_tool: Option<String>,
}

impl FreehandLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_line(&mut self, line: &str) {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            self.apply(&v);
        }
    }

    /// The command (or tool) still running.
    pub fn activity(&self) -> Option<&str> {
        self.open_tool.as_deref()
    }

    pub fn cache(&self, config: Option<&Config>) -> Option<Cache> {
        let request = self.cache_request.as_ref()?;
        let configured_model = config.and_then(|c| c.model.as_deref());
        if let (Some(configured), Some(requested)) = (configured_model, request.model.as_deref())
            && configured != requested
        {
            return None;
        }
        if let Some(expires) = request.expires {
            return Some(Cache::Exact(expires));
        }
        if config.and_then(|c| c.provider.as_deref()) == Some("anthropic")
            && let Some(base) = request.estimated_base
        {
            return Some(Cache::Estimated(base + ANTHROPIC_CACHE_TTL));
        }
        Some(Cache::Unknown)
    }

    /// Called between the head and the tail of a journal whose middle was
    /// skipped: a call in the head may have ended in the middle.
    pub fn forget_open(&mut self) {
        self.open_tool = None;
        self.sig = None;
    }

    pub fn apply(&mut self, v: &Value) {
        let Some(kind) = util::s(v, "kind") else {
            return;
        };
        let t = util::f(v, "ts");
        if let Some(t) = t {
            self.last_write_t = Some(self.last_write_t.map_or(t, |x| x.max(t)));
        }
        let flag = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
        self.apply_cache(v, kind, t);
        // Records that belong to a turn; `!command` output shared between
        // turns, compaction calls, rewinds and edits do not.
        let turn_record = match kind {
            "user" => !flag("context_only"),
            "model_call" => util::s(v, "purpose").is_none(),
            "assistant" | "tool_call" | "tool_result" | "tool_error" | "interrupt" | "turn_end"
            | "finish" => true,
            _ => false,
        };
        if !turn_record {
            return;
        }
        if let Some(t) = t {
            self.last_turn_t = Some(t);
        }
        self.last_turn = Some((util::u(v, "turn").unwrap_or(0), kind == "user"));
        // A call FreeHand rejected (bad arguments, an unknown tool) has no
        // result: the next record of the turn closes it.
        if kind != "assistant" {
            self.open_tool = None;
        }
        match kind {
            "user" => {
                self.has_conversation = true;
                let text = prompt_text(util::s(v, "text").unwrap_or(""));
                if !text.is_empty() {
                    if self.first_prompt.is_none() {
                        self.first_prompt = Some(short(text, 60));
                    }
                    self.last_prompt = Some(short_text(text, 200));
                }
                self.set(t, State::Working, None, None);
            }
            "model_call" => {
                self.has_conversation = true;
                if let Some(m) = util::s(v, "model") {
                    self.model = Some(m.to_string());
                }
                self.set(t, State::Working, None, None);
            }
            "tool_call" => {
                let tool = util::s(v, "tool").unwrap_or("tool");
                let command = util::s(v, "args")
                    .and_then(|a| serde_json::from_str::<Value>(a).ok())
                    .and_then(|a| util::s(&a, "command").map(|c| short(c, 60)))
                    .filter(|c| !c.is_empty());
                self.open_tool = Some(command.unwrap_or_else(|| short(tool, 60)));
                self.set(t, State::Working, None, None);
            }
            "interrupt" => self.set(t, State::Done, Some("aborted"), None),
            "turn_end" => {
                let status = util::s(v, "status").unwrap_or("error");
                let detail = util::s(v, "summary").map(|s| short(s, 200));
                self.set(t, State::Error, Some(status), detail);
            }
            "finish" => {
                let status = util::s(v, "status").unwrap_or("done");
                let detail = util::s(v, "summary").map(|s| short(s, 200));
                if IDLE.contains(&status) {
                    self.set(t, State::Done, None, None);
                } else if status == "interrupted" {
                    self.set(t, State::Done, Some("aborted"), None);
                } else {
                    self.set(t, State::Error, Some(status), detail);
                }
            }
            _ => {}
        }
    }

    pub fn apply_cache_line(&mut self, line: &str) {
        if let Ok(v) = serde_json::from_str::<Value>(line)
            && let Some(kind) = util::s(&v, "kind")
        {
            self.apply_cache(&v, kind, util::f(&v, "ts"));
        }
    }

    fn apply_cache(&mut self, v: &Value, kind: &str, t: Option<f64>) {
        match kind {
            // Compaction rewrites the prefix; neither the old main cache nor
            // the compactor's cache applies to the next main request.
            "model_call" if util::s(v, "purpose") == Some("compaction") => {
                self.cache_request = None;
            }
            "model_call" if util::s(v, "purpose").is_none() => {
                self.cache_request = Some(CacheRequest {
                    model: util::s(v, "request_model")
                        .or_else(|| util::s(v, "model"))
                        .map(str::to_string),
                    expires: util::f(v, "cache_expires_at"),
                    completed: t,
                    estimated_base: t
                        .map(|t| t - util::f(v, "latency_s").filter(|&s| s >= 0.0).unwrap_or(0.0)),
                });
            }
            "cache_keepalive" if v.get("ok").and_then(Value::as_bool) == Some(true) => {
                if let (Some(t), Some(request)) = (t, self.cache_request.as_mut())
                    && request.completed.is_none_or(|completed| t >= completed)
                    && request.estimated_base.is_none_or(|base| t >= base)
                {
                    request.estimated_base = Some(t);
                }
            }
            _ => {}
        }
    }

    fn set(&mut self, t: Option<f64>, state: State, reason: Option<&str>, detail: Option<String>) {
        let Some(t) = t else { return };
        if self.sig.as_ref().is_some_and(|s| t < s.t) {
            return;
        }
        self.sig = Some(Sig {
            t,
            state,
            reason: reason.map(str::to_string),
            detail,
            provisional: false,
        });
    }
}

/// `s` trimmed, its lines joined by spaces, at most `max` characters.
fn short_text(s: &str, max: usize) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    short(&joined, max)
}

pub fn label() -> &'static str {
    "Freehand"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_optional_provider_and_billing_total() {
        assert_eq!(
            Config::parse(r#"{"provider":"copilot"}"#)
                .unwrap()
                .provider
                .as_deref(),
            Some("copilot")
        );
        assert_eq!(Config::parse("{}").unwrap().provider, None);
        let meta = Meta::parse(r#"{"cost_known":false,"nano_aiu":1625100000}"#, 0.0).unwrap();
        assert!(!meta.cost_known);
        assert_eq!(meta.nano_aiu, Some(1_625_100_000));
        for text in ["{}", r#"{"nano_aiu":null}"#, r#"{"nano_aiu":"1625100000"}"#] {
            let meta = Meta::parse(text, 0.0).unwrap();
            assert!(meta.cost_known);
            assert_eq!(meta.nano_aiu, None);
        }
    }

    #[test]
    fn latest_main_call_drops_previous_exact_expiry() {
        let mut log = FreehandLog::new();
        log.apply_line(r#"{"kind":"model_call","model":"claude","cache_expires_at":400.25}"#);
        assert!(matches!(log.cache(None), Some(Cache::Exact(400.25))));
        log.apply_line(r#"{"kind":"model_call","model":"claude","cache_expires_at":null}"#);
        assert!(matches!(log.cache(None), Some(Cache::Unknown)));
    }

    struct Fixture {
        info: Info,
        config: Config,
        meta: Meta,
        log: FreehandLog,
        task: Option<String>,
    }

    fn fixture(name: &str) -> Fixture {
        let dir = format!(
            "{}/tests/fixtures/freehand/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let read = |f: &str| std::fs::read_to_string(format!("{dir}/{f}")).unwrap();
        let mut log = FreehandLog::new();
        read("log/journal.jsonl")
            .lines()
            .for_each(|l| log.apply_line(l));
        Fixture {
            info: Info::parse(&read("session.json")).unwrap(),
            config: Config::parse(&read("config.json")).unwrap(),
            meta: Meta::parse(&read(".state/meta.json"), 1.0).unwrap(),
            log,
            task: std::fs::read_to_string(format!("{dir}/task.md"))
                .ok()
                .and_then(|t| task_prompt(&t)),
        }
    }

    fn state(f: &Fixture) -> (Option<State>, Option<State>) {
        (
            f.log.sig.as_ref().map(|s| s.state),
            f.meta.sig(&f.log).map(|s| s.state),
        )
    }

    #[test]
    fn interactive_turns() {
        let f = fixture("turn");
        assert_eq!(f.info.title.as_deref(), Some("Hello file"));
        assert_eq!(f.info.cwd.as_deref(), Some("/home/me/work"));
        assert_eq!(f.info.interactive, Some(true));
        assert_eq!(f.config.model.as_deref(), Some("fake"));
        assert_eq!(f.config.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(f.config.context_window, Some(400_000));
        assert_eq!(f.log.first_prompt.as_deref(), Some("Create hello.txt"));
        assert_eq!(f.log.last_prompt.as_deref(), Some("Now say bye"));
        assert!(f.log.has_conversation);
        assert_eq!(f.log.model.as_deref(), Some("fake"));
        assert_eq!(f.log.activity(), None);
        // The last turn is still Working in the journal; the meta closes it.
        assert_eq!(state(&f), (Some(State::Working), Some(State::Idle)));
        assert_eq!(f.meta.last_context_tokens, Some(1002));
        assert!(f.meta.cost_known);
        assert!(f.meta.cost_usd.is_some_and(|c| c > 0.0));
        assert_eq!(f.task, None);
    }

    #[test]
    fn interrupted_turn() {
        let f = fixture("interrupt");
        assert_eq!(f.log.first_prompt.as_deref(), Some("Sleep a while"));
        assert_eq!(f.log.activity(), None);
        let sig = f.log.sig.clone().unwrap();
        assert_eq!(
            (sig.state, sig.reason.as_deref()),
            (State::Done, Some("aborted"))
        );
        // The meta says `idle`: the reducer keeps the Done.
        assert_eq!(f.meta.sig(&f.log).map(|s| s.state), Some(State::Idle));
    }

    #[test]
    fn failed_turn() {
        let f = fixture("error");
        let sig = f.log.sig.clone().unwrap();
        assert_eq!(
            (sig.state, sig.reason.as_deref()),
            (State::Error, Some("error"))
        );
        let meta = f.meta.sig(&f.log).unwrap();
        assert_eq!(
            (meta.state, meta.reason.as_deref()),
            (State::Error, Some("error"))
        );
    }

    #[test]
    fn headless_run() {
        let f = fixture("headless");
        assert_eq!(f.info.interactive, Some(false));
        // No message in the journal: the model call makes it a conversation.
        assert!(f.log.has_conversation);
        assert_eq!(f.log.first_prompt, None);
        // By lines: a Windows checkout may give task.md CRLF line ends.
        let task: Vec<&str> = f.task.as_deref().unwrap().lines().collect();
        assert_eq!(task, ["Write the release notes", "for 1.4"]);
        assert_eq!(state(&f), (Some(State::Done), Some(State::Idle)));
    }

    fn line(turn: u64, ts: f64, kind: &str, extra: &str) -> String {
        format!(r#"{{"ts": {ts}, "turn": {turn}, "kind": "{kind}"{extra}}}"#)
    }

    fn meta(turn: u64, status: &str) -> Meta {
        Meta::parse(&format!(r#"{{"turn": {turn}, "status": "{status}"}}"#), 0.0).unwrap()
    }

    #[test]
    fn meta_counts_only_for_the_last_turn() {
        let mut log = FreehandLog::new();
        log.apply_line(&line(0, 10.0, "user", r#", "text": "hi""#));
        log.apply_line(&line(1, 11.0, "model_call", r#", "model": "m""#));
        log.apply_line(&line(1, 11.0, "assistant", r#", "text": "hello""#));
        assert!(meta(1, "idle").sig(&log).is_some());
        assert!(meta(0, "idle").sig(&log).is_none());
        // A new message: the idle meta from the last turn is old.
        log.apply_line(&line(1, 20.0, "user", r#", "text": "again""#));
        assert!(meta(1, "idle").sig(&log).is_none());
        // Its first step still runs: no meta saved for it yet.
        log.apply_line(&line(2, 21.0, "model_call", ""));
        log.apply_line(&line(
            2,
            21.0,
            "tool_call",
            r#", "tool": "bash", "args": "{\"command\": \"sleep 9\"}""#,
        ));
        assert!(meta(1, "idle").sig(&log).is_none());
        assert_eq!(log.activity(), Some("sleep 9"));
        assert!(meta(2, "running").sig(&log).is_none());
        let s = meta(2, "context_full").sig(&log).unwrap();
        assert_eq!(
            (s.state, s.reason.as_deref(), s.t),
            (State::Error, Some("context_full"), 21.0)
        );
        // Between turns: `!command` output is not a turn record.
        log.apply_line(&line(3, 30.0, "tool_result", ""));
        log.apply_line(&line(
            3,
            31.0,
            "user",
            r#", "text": "ls", "context_only": true"#,
        ));
        let s = meta(3, "idle").sig(&log).unwrap();
        assert_eq!((s.state, s.t), (State::Idle, 30.0));
        assert_eq!(log.last_prompt.as_deref(), Some("again"));
        assert_eq!(meta(3, "interrupted").sig(&log).unwrap().state, State::Done);
    }

    #[test]
    fn open_call_closes_at_the_next_turn_record() {
        let mut log = FreehandLog::new();
        log.apply_line(&line(
            1,
            1.0,
            "tool_call",
            r#", "tool": "bash", "args": "{\"command\": \"make\", \"timeout_s\": -1}""#,
        ));
        assert_eq!(log.activity(), Some("make"));
        log.apply_line(&line(2, 2.0, "model_call", ""));
        assert_eq!(log.activity(), None);
        log.apply_line(&line(
            2,
            3.0,
            "tool_call",
            r#", "tool": "web_fetch", "args": "{}""#,
        ));
        assert_eq!(log.activity(), Some("web_fetch"));
        log.apply_line(&line(2, 4.0, "tool_error", ""));
        assert_eq!(log.activity(), None);
        log.apply_line(&line(
            2,
            5.0,
            "tool_call",
            r#", "tool": "bash", "args": "{\"command\": \"x\"}""#,
        ));
        log.forget_open();
        assert_eq!((log.activity(), log.sig.is_none()), (None, true));
    }

    #[test]
    fn prompts_drop_the_context_block() {
        assert_eq!(
            prompt_text("<context>\n<a>x</a>\n</context>\n\n  Fix it\nplease "),
            "Fix it\nplease"
        );
        assert_eq!(prompt_text("plain"), "plain");
        let mut log = FreehandLog::new();
        // An image-only first message: no text, still a turn.
        log.apply_line(&line(
            0,
            1.0,
            "user",
            r#", "text": "<context>x</context>\n", "images": 1"#,
        ));
        assert_eq!(log.first_prompt, None);
        assert!(log.has_conversation);
        assert_eq!(log.sig.as_ref().map(|s| s.state), Some(State::Working));
        log.apply_line(&line(
            1,
            2.0,
            "user",
            r#", "text": "a\nb", "steered": true"#,
        ));
        assert_eq!(
            (log.first_prompt.as_deref(), log.last_prompt.as_deref()),
            (Some("a"), Some("a b"))
        );
        // A compaction call is no turn record.
        log.apply_line(&line(
            1,
            3.0,
            "model_call",
            r#", "purpose": "compaction", "model": "small""#,
        ));
        assert_eq!((log.last_turn_t, log.model.as_deref()), (Some(2.0), None));
    }

    #[test]
    fn headless_finish_statuses() {
        for (status, state, reason) in [
            ("done", State::Done, None),
            ("interrupted", State::Done, Some("aborted")),
            ("stopped_max_cost", State::Error, Some("stopped_max_cost")),
        ] {
            let mut log = FreehandLog::new();
            log.apply_line(&line(1, 1.0, "model_call", ""));
            log.apply_line(&line(
                1,
                2.0,
                "finish",
                &format!(r#", "status": "{status}""#),
            ));
            let s = log.sig.unwrap();
            assert_eq!((s.state, s.reason.as_deref()), (state, reason));
        }
    }

    #[test]
    fn tolerant_parsing() {
        assert_eq!(Meta::parse("{\"turn\": 3, \"sta", 0.0), None);
        assert_eq!(Info::parse("[]"), None);
        let m = Meta::parse(r#"{"cost_usd": 1.5, "cost_known": false}"#, 0.0).unwrap();
        assert!(!m.cost_known);
        assert!(Meta::parse("{}", 0.0).unwrap().cost_known);
        assert_eq!(task_prompt("<context>x</context>\n"), None);
    }
}
