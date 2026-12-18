//! Engine over temporary roots: initial scan, appended lines, hook merge,
//! Copilot liveness by `.hold`, FreeHand sessions, and Pulse File
//! housekeeping.

use nuff_pulse::engine::{Engine, Options};
use nuff_pulse::model::{Display, Origin, Runtime, SessionKey};
use nuff_pulse::procs::{Hold, Probe};
use nuff_pulse::roots::{Root, RootKind};
use nuff_pulse::util::parse_iso;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const VSCODE_ID: &str = "00000000-0000-4000-8000-000000000002";

#[derive(Default, Clone)]
struct World {
    alive: HashMap<u32, bool>,
    holds: HashMap<PathBuf, Hold>,
    /// macOS: a `.hold` shows only that it exists.
    holds_hidden: bool,
}

struct FakeProbe(World);

impl Probe for FakeProbe {
    fn alive(&self, pid: u32, _started: Option<f64>) -> Option<bool> {
        Some(*self.0.alive.get(&pid).unwrap_or(&false))
    }
    fn hold(&self, path: &Path) -> Hold {
        *self.0.holds.get(path).unwrap_or(&Hold::Missing)
    }
    fn holds_visible(&self) -> bool {
        !self.0.holds_hidden
    }
    fn exe_and_parent(&self, _pid: u32) -> Option<(String, Option<String>)> {
        Some(("copilot.exe".into(), Some("pwsh.exe".into())))
    }
}

struct Setup {
    dir: PathBuf,
    world: Arc<Mutex<World>>,
}

impl Setup {
    fn new(name: &str) -> Setup {
        let dir =
            std::env::temp_dir().join(format!("nuff-pulse-engine-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Setup {
            dir,
            world: Arc::new(Mutex::new(World::default())),
        }
    }

    fn roots(&self) -> Vec<Root> {
        let r = |kind, sub: &str| Root {
            kind,
            path: self.dir.join(sub),
            origin: Origin::Local,
            poll: false,
        };
        vec![
            r(RootKind::Claude, "claude"),
            r(RootKind::Copilot, "copilot"),
            r(RootKind::Pulse, "pulse"),
            r(RootKind::Freehand, "freehand"),
        ]
    }

    fn engine(&self) -> Engine {
        let world = self.world.clone();
        let opts = Options {
            watch: false,
            probe: Box::new(move || Box::new(FakeProbe(world.lock().unwrap().clone()))),
        };
        Engine::new(self.roots(), opts)
    }

    fn copilot_dir(&self, id: &str) -> PathBuf {
        self.dir.join("copilot").join("session-state").join(id)
    }

    fn freehand_dir(&self, id: &str) -> PathBuf {
        self.dir.join("freehand").join("sessions").join(id)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn append(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .unwrap();
    f.write_all(s.as_bytes()).unwrap();
}

fn copy_copilot_fixture(setup: &Setup, name: &str, id: &str, keep_lines: Option<usize>) -> PathBuf {
    let dir = setup.copilot_dir(id);
    std::fs::create_dir_all(&dir).unwrap();
    let events = std::fs::read_to_string(format!("{FIX}/copilot/{name}/events.jsonl")).unwrap();
    let kept: Vec<&str> = events
        .lines()
        .take(keep_lines.unwrap_or(usize::MAX))
        .collect();
    std::fs::write(dir.join("events.jsonl"), kept.join("\n") + "\n").unwrap();
    std::fs::copy(
        format!("{FIX}/copilot/{name}/workspace.yaml"),
        dir.join("workspace.yaml"),
    )
    .unwrap();
    dir.join("events.jsonl")
}

fn key(runtime: Runtime, id: &str) -> SessionKey {
    SessionKey {
        runtime,
        origin: Origin::Local,
        id: id.into(),
    }
}

#[test]
fn copilot_startup_is_not_a_conversation() {
    let setup = Setup::new("copilot-startup");
    let events = setup.copilot_dir(VSCODE_ID).join("events.jsonl");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    append(
        &events,
        "{\"type\":\"session.start\",\"timestamp\":\"2025-11-24T16:00:00Z\",\"data\":{}}\n",
    );
    let mut engine = setup.engine();
    engine.start(now);
    assert!(engine.model.rows(now, 0.0).is_empty());

    append(
        &events,
        "{\"type\":\"user.message\",\"timestamp\":\"2025-11-24T16:01:01Z\",\"data\":{\"content\":\"A real request\"}}\n",
    );
    engine.poll(now + 3.0);
    let rows = engine.model.rows(now + 3.0, 0.0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "A real request");
}

#[test]
fn deleted_copilot_logs_disappear_despite_hooks_and_can_be_recreated() {
    for polled in [false, true] {
        let setup = Setup::new(if polled {
            "deleted-polled"
        } else {
            "deleted-local"
        });
        let events = setup.copilot_dir(VSCODE_ID).join("events.jsonl");
        let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
        let message = |content: &str| {
            serde_json::json!({
                "type": "user.message",
                "timestamp": "2025-11-24T16:00:50Z",
                "data": {"content": content}
            })
            .to_string()
                + "\n"
        };
        append(
            &events,
            &message("Please write a brief title for this conversation"),
        );
        let hooks = setup
            .dir
            .join("pulse")
            .join("sessions")
            .join(format!("copilot-{VSCODE_ID}.hooks.jsonl"));
        append(
            &hooks,
            &format!(
                "{{\"v\":1,\"t\":{now},\"runtime\":\"copilot\",\"session_id\":\"{VSCODE_ID}\",\"state\":\"done\"}}\n"
            ),
        );
        let mut engine = setup.engine();
        if polled {
            let mut roots = setup.roots();
            for root in &mut roots {
                root.poll = true;
            }
            engine.set_roots(roots, now);
        }
        engine.start(now);
        assert_eq!(engine.model.rows(now, 0.0).len(), 1);

        std::fs::remove_file(&events).unwrap();
        std::fs::write(
            setup.copilot_dir(VSCODE_ID).join("workspace.yaml"),
            format!("id: {VSCODE_ID}\ncwd: C:\\work\\project\n"),
        )
        .unwrap();
        assert!(engine.poll(now + 6.0));
        assert!(engine.model.rows(now + 6.0, 0.0).is_empty());
        // Later hook writes cannot revive a log the host deleted.
        append(
            &hooks,
            &format!(
                "{{\"v\":1,\"t\":{},\"runtime\":\"copilot\",\"session_id\":\"{VSCODE_ID}\",\"state\":\"working\"}}\n",
                now + 7.0
            ),
        );
        engine.poll(now + 12.0);
        assert!(engine.model.rows(now + 12.0, 0.0).is_empty());
        std::fs::OpenOptions::new()
            .write(true)
            .open(setup.copilot_dir(VSCODE_ID).join("workspace.yaml"))
            .unwrap()
            .set_modified(
                SystemTime::UNIX_EPOCH + Duration::from_secs((now - 3.0 * 86400.0) as u64),
            )
            .unwrap();
        let mut restarted = setup.engine();
        restarted.start(now + 12.0);
        assert!(
            restarted.model.rows(now + 12.0, 0.0).is_empty(),
            "leftover workspace metadata and hooks must not recreate phantom rows"
        );

        // Recreate a larger log: it must not reuse the old tail offset or title.
        std::fs::write(&events, "").unwrap();
        engine.poll(now + 65.0);
        assert!(engine.model.rows(now + 65.0, 0.0).is_empty());
        let replacement = message(&"A real request ".repeat(20));
        append(&events, &replacement[..replacement.len() - 1]);
        engine.poll(now + 71.0);
        assert!(engine.model.rows(now + 71.0, 0.0).is_empty());
        append(&events, "\n");
        engine.poll(now + 77.0);
        let rows = engine.model.rows(now + 77.0, 0.0);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].title.starts_with("A real request "));
    }
}

#[test]
fn copilot_hooks_without_a_previously_read_log_are_still_listed() {
    let setup = Setup::new("copilot-hook-only");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    let hooks = setup
        .dir
        .join("pulse")
        .join("sessions")
        .join(format!("copilot-{VSCODE_ID}.hooks.jsonl"));
    append(
        &hooks,
        &format!(
            "{{\"v\":1,\"t\":{now},\"runtime\":\"copilot\",\"session_id\":\"{VSCODE_ID}\",\"state\":\"done\"}}\n"
        ),
    );
    let mut engine = setup.engine();
    engine.start(now);
    assert_eq!(engine.model.rows(now, 0.0).len(), 1);
}

#[test]
fn copilot_subagent_hooks_do_not_create_a_second_session() {
    let setup = Setup::new("copilot-subagent-hooks");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    let child = "00000000-0000-4000-8000-000000000003";
    let hooks = setup
        .dir
        .join("pulse")
        .join("sessions")
        .join(format!("copilot-{child}.hooks.jsonl"));
    append(
        &hooks,
        &format!(
            "{{\"v\":1,\"t\":{now},\"runtime\":\"copilot\",\"session_id\":\"{child}\",\"state\":\"done\"}}\n"
        ),
    );
    let events = setup.copilot_dir(VSCODE_ID).join("events.jsonl");
    append(
        &events,
        "{\"type\":\"user.message\",\"data\":{\"content\":\"Run a task\"}}\n",
    );
    let mut engine = setup.engine();
    engine.start(now);
    assert_eq!(engine.model.rows(now, 0.0).len(), 2);

    for (kind, time) in [
        ("subagent.started", now + 10.0),
        ("subagent.completed", now + 20.0),
    ] {
        append(
            &events,
            &format!(
                "{{\"type\":\"{kind}\",\"agentId\":\"{child}\",\"data\":{{\"toolCallId\":\"task\"}}}}\n"
            ),
        );
        engine.poll(time);
        let rows = engine.model.rows(time, 0.0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, key(Runtime::Copilot, VSCODE_ID));
    }
    let mut restarted = setup.engine();
    restarted.start(now);
    assert_eq!(restarted.model.rows(now, 0.0).len(), 1);
}

#[test]
fn copilot_polled_log_recreated_between_size_check_and_root_scan_is_reread() {
    let setup = Setup::new("copilot-polled-replacement");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    let events = setup.copilot_dir(VSCODE_ID).join("events.jsonl");
    let message = "{\"type\":\"user.message\",\"data\":{\"content\":\"Old request\"}}\n";
    append(&events, message);
    let mut roots = setup.roots();
    roots[1].poll = true;
    let mut engine = setup.engine();
    engine.set_roots(roots, now);
    engine.start(now);
    assert_eq!(engine.model.rows(now, 0.0)[0].title, "Old request");
    std::fs::remove_file(&events).unwrap();
    engine.poll(now + 3.0); // Size check, before the polled root's next scan.
    assert!(engine.model.rows(now + 3.0, 0.0).is_empty());
    append(&events, &message.replace("Old request", "New request"));
    engine.poll(now + 6.0);
    assert_eq!(engine.model.rows(now + 6.0, 0.0)[0].title, "New request");
}

#[test]
fn copilot_conversation_in_skipped_middle_is_still_listed() {
    let setup = Setup::new("copilot-middle-message");
    let events = setup.copilot_dir(VSCODE_ID).join("events.jsonl");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    append(&events, "{\"type\":\"session.start\",\"data\":{}}\n");
    append(
        &events,
        &(serde_json::json!({
            "type": "user.message",
            "data": {"content": "A long real request ".repeat(5000)}
        })
        .to_string()
            + "\n"),
    );
    append(
        &events,
        "{\"type\":\"assistant.message\",\"data\":{\"content\":\"A real reply\"}}\n",
    );
    append(
        &events,
        &format!("{{\"toolResult\":\"{}\"}}\n", "x".repeat(400 * 1024)),
    );
    append(
        &events,
        "{\"type\":\"session.shutdown\",\"timestamp\":\"2025-11-24T16:00:50Z\",\"data\":{}}\n",
    );
    let mut engine = setup.engine();
    engine.start(now);
    let rows = engine.model.rows(now, 0.0);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].title.starts_with("A long real request "));
}

#[test]
fn copilot_valid_log_in_another_root_overrides_leftover_metadata() {
    let setup = Setup::new("copilot-multiple-roots");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    let events = copy_copilot_fixture(&setup, "vscode", VSCODE_ID, None);
    let other = setup.dir.join("other-copilot");
    append(
        &other
            .join("session-state")
            .join(VSCODE_ID)
            .join("workspace.yaml"),
        &format!("id: {VSCODE_ID}\n"),
    );
    let mut roots = setup.roots();
    roots.push(Root {
        kind: RootKind::Copilot,
        path: other,
        origin: Origin::Local,
        poll: false,
    });
    let mut engine = setup.engine();
    engine.set_roots(roots, now);
    engine.start(now);
    assert_eq!(engine.model.rows(now, 0.0).len(), 1);
    engine.poll(now + 65.0);
    assert_eq!(engine.model.rows(now + 65.0, 0.0).len(), 1);
    std::fs::remove_file(events).unwrap();
    engine.poll(now + 68.0);
    assert!(engine.model.rows(now + 68.0, 0.0).is_empty());
}

#[test]
fn copilot_session_follows_appends_and_liveness() {
    let setup = Setup::new("copilot");
    // Up to (excluding) the ask_user tool start of the VS Code fixture.
    let all = std::fs::read_to_string(format!("{FIX}/copilot/vscode/events.jsonl")).unwrap();
    let lines: Vec<&str> = all.lines().collect();
    let ask = lines
        .iter()
        .position(|l| l.contains("\"toolName\":\"ask_user\"") && l.contains("tool.execution_start"))
        .unwrap();
    let events = copy_copilot_fixture(&setup, "vscode", VSCODE_ID, Some(ask));
    let dir = setup.copilot_dir(VSCODE_ID);
    std::fs::write(dir.join("inuse.4242.lock"), "4242").unwrap();
    std::fs::write(dir.join("inuse.4242.hold"), "").unwrap();
    {
        let mut w = setup.world.lock().unwrap();
        w.alive.insert(4242, true);
        w.holds.insert(dir.join("inuse.4242.hold"), Hold::Held);
    }
    let t_ask = parse_iso("2025-11-24T16:00:51Z").unwrap();
    let mut e = setup.engine();
    e.start(t_ask);
    let k = key(Runtime::Copilot, VSCODE_ID);
    let row = e.model.row(&k, &e.model.sessions[&k], t_ask);
    assert_eq!(row.state, Display::Working);
    assert_eq!(row.label, "Copilot · VS Code");
    assert_eq!(row.title, "Test prompt session");
    assert_eq!(row.workspace, "project");
    assert_eq!(row.focus_pid, Some(4242));

    // The question is asked: Needs you, raised by the next size check.
    append(&events, &format!("{}\n", lines[ask]));
    assert!(e.poll(t_ask + 3.0));
    let row = e.model.row(&k, &e.model.sessions[&k], t_ask + 3.0);
    assert_eq!((row.state, row.alert), (Display::NeedsYou, true));
    assert_eq!(row.reason.as_deref(), Some("question"));
    assert_eq!(row.activity.as_deref(), Some("Asking user"));

    // The rest of the session, minus the shutdown: provisional Done.
    let rest: Vec<&str> = lines[ask + 1..]
        .iter()
        .copied()
        .filter(|l| !l.contains("session.shutdown"))
        .collect();
    append(&events, &(rest.join("\n") + "\n"));
    // The final turn_end is at 16:01:10.532.
    let t_done = parse_iso("2025-11-24T16:01:12Z").unwrap();
    e.poll(t_done);
    let row = e.model.row(&k, &e.model.sessions[&k], t_done);
    assert_eq!(
        (row.state, row.alert),
        (Display::Done, false),
        "provisional Done waits 3 s"
    );
    let row = e.model.row(&k, &e.model.sessions[&k], t_done + 2.0);
    assert_eq!((row.state, row.alert), (Display::Done, true));
    assert!(row.cache_level.is_some());

    // A hook agentStop line arrives; then the user clicks the row.
    let pulse = setup
        .dir
        .join("pulse/sessions")
        .join(format!("copilot-{VSCODE_ID}.hooks.jsonl"));
    append(
        &pulse,
        &format!(
            r#"{{"v":1,"t":{},"runtime":"copilot","session_id":"{VSCODE_ID}","event":"agentStop","state":"done","reason":"end_turn"}}{}"#,
            t_done + 1.0,
            "\n"
        ),
    );
    e.poll(t_done + 61.0); // rescan finds the new Pulse File
    assert!(e.model.sessions[&k].hooks.sig.is_some());
    e.acknowledge(&k, t_done + 62.0);
    let row = e.model.row(&k, &e.model.sessions[&k], t_done + 62.0);
    assert_eq!((row.state, row.alert), (Display::Idle, false));

    // The process exits and removes its lock files: Ended at the next check.
    std::fs::remove_file(dir.join("inuse.4242.hold")).unwrap();
    std::fs::remove_file(dir.join("inuse.4242.lock")).unwrap();
    setup.world.lock().unwrap().alive.insert(4242, false);
    e.poll(t_done + 100.0);
    let row = e.model.row(&k, &e.model.sessions[&k], t_done + 100.0);
    assert_eq!(row.state, Display::Ended);
    assert!(!row.active);
}

#[test]
fn copilot_cost_backfills_the_skipped_middle_and_tails_new_usage() {
    let setup = Setup::new("copilot-cost");
    let events = setup.copilot_dir(VSCODE_ID).join("events.jsonl");
    let now = parse_iso("2025-11-24T16:01:00Z").unwrap();
    append(
        &events,
        "{\"type\":\"session.start\",\"timestamp\":\"2025-11-24T16:00:00Z\"}\n",
    );
    append(
        &events,
        &format!("{{\"padding\":\"{}\"}}\n", "x".repeat(70 * 1024)),
    );
    let usage = |sequence: u64, total: u64, padding: usize| {
        serde_json::json!({
            "type": "session.usage_record",
            "timestamp": "2025-11-24T16:00:50Z",
            "data": {"usage": {
                "accounting": {"sourceSessionId": VSCODE_ID, "sequence": sequence},
                "aiCreditsStatus": "complete",
                "copilotUsage": {"totalNanoAiu": total}
            }},
            "padding": "x".repeat(padding)
        })
        .to_string()
    };
    append(&events, &(usage(1, 200, 0) + "\n"));
    // This usage record straddles the tail boundary.
    append(&events, &(usage(2, 100, 260 * 1024) + "\n"));
    append(&events, &(usage(3, 10, 0) + "\n"));
    let mut engine = setup.engine();
    engine.start(now);
    let k = key(Runtime::Copilot, VSCODE_ID);
    let cost = |e: &Engine| e.model.row(&k, &e.model.sessions[&k], now).cost.nano_aiu;
    assert_eq!(cost(&engine), Some(310));

    append(&events, &usage(4, 5, 0));
    engine.poll(now + 3.0);
    assert_eq!(cost(&engine), Some(310));
    append(&events, "\n");
    engine.poll(now + 6.0);
    assert_eq!(cost(&engine), Some(315));

    std::fs::write(&events, usage(1, 20, 0) + "\n").unwrap();
    engine.poll(now + 9.0);
    assert_eq!(cost(&engine), Some(20));
}

#[test]
fn leftover_hold_after_a_hard_kill_is_not_live() {
    let setup = Setup::new("leftover");
    copy_copilot_fixture(
        &setup,
        "cli",
        "00000000-0000-4000-8000-000000000003",
        Some(20),
    );
    let dir = setup.copilot_dir("00000000-0000-4000-8000-000000000003");
    std::fs::write(dir.join("inuse.77.hold"), "").unwrap();
    setup
        .world
        .lock()
        .unwrap()
        .holds
        .insert(dir.join("inuse.77.hold"), Hold::Free);
    let now = parse_iso("2025-11-24T16:00:30Z").unwrap();
    let mut e = setup.engine();
    e.start(now);
    let k = key(Runtime::Copilot, "00000000-0000-4000-8000-000000000003");
    let row = e.model.row(&k, &e.model.sessions[&k], now);
    assert_eq!(row.state, Display::Ended);
    assert_eq!(row.reason.as_deref(), Some("not_live"));
}

#[test]
fn claude_transcript_hooks_and_status() {
    let setup = Setup::new("claude");
    let id = "11111111-2222-3333-4444-555555555555";
    let transcript = setup
        .dir
        .join("claude/projects/C--work-project")
        .join(format!("{id}.jsonl"));
    let fixture = std::fs::read_to_string(format!("{FIX}/claude-transcript-01.jsonl")).unwrap();
    append(&transcript, &fixture);
    let pulse = setup
        .dir
        .join("pulse/sessions")
        .join(format!("claude-{id}.hooks.jsonl"));
    let last = fixture
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| {
            v.get("timestamp")
                .and_then(|t| t.as_str())
                .and_then(parse_iso)
        })
        .fold(0.0, f64::max);
    let line = |t: f64, state: &str, reason: &str| {
        format!(
            r#"{{"v":1,"t":{t},"runtime":"claude","session_id":"{id}","event":"x","state":"{state}","reason":"{reason}","detail":"Allow Bash: cargo test","host":{{"os":"windows","agent_pid":900,"agent_started":1.0}}}}{}"#,
            "\n"
        )
    };
    append(&pulse, &line(last + 1.0, "needs_you", "permission_prompt"));
    setup.world.lock().unwrap().alive.insert(900, true);

    let mut e = setup.engine();
    e.start(last + 2.0);
    let k = key(Runtime::Claude, id);
    let row = e.model.row(&k, &e.model.sessions[&k], last + 2.0);
    assert_eq!((row.state, row.alert), (Display::NeedsYou, true));
    assert_eq!(row.detail.as_deref(), Some("Allow Bash: cargo test"));
    assert_eq!(row.label, "Claude app");
    assert_eq!(row.focus_pid, Some(900));
    assert_eq!(row.model.as_deref(), Some("claude-opus-5-5"));
    assert!(row.context.is_some());
    assert_eq!(row.resume_command, format!("claude --resume {id}"));

    // The user approves: Claude's status file turns busy.
    let status = setup.dir.join("claude/sessions/900.json");
    append(
        &status,
        &format!(
            r#"{{"pid":900,"sessionId":"{id}","status":"busy","statusUpdatedAt":{}}}"#,
            ((last + 3.0) * 1000.0) as u64
        ),
    );
    e.poll(last + 63.0);
    let row = e.model.row(&k, &e.model.sessions[&k], last + 63.0);
    assert_eq!(row.state, Display::Working);

    // `/clear`: the same process now runs another session.
    let other = "99999999-2222-3333-4444-555555555555";
    // Same size, and on a coarse clock (Windows) the same mtime as the read
    // above: pin the mtime so every platform sees that stamp.
    let mtime = std::fs::metadata(&status).unwrap().modified().unwrap();
    std::fs::write(
        &status,
        format!(
            r#"{{"pid":900,"sessionId":"{other}","status":"idle","statusUpdatedAt":{}}}"#,
            ((last + 4.0) * 1000.0) as u64
        ),
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&status)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    e.poll(last + 130.0); // next rescan re-reads the status file
    assert!(e.model.sessions[&k].status.is_none());
    assert_eq!(
        e.model.sessions[&key(Runtime::Claude, other)]
            .status
            .as_ref()
            .unwrap()
            .pid,
        900
    );
    let row = e.model.row(&k, &e.model.sessions[&k], last + 130.0);
    assert_eq!(
        (row.state, row.alert, row.active),
        (Display::Ended, false, false)
    );
    assert_eq!(row.reason.as_deref(), Some("cleared"));
}

#[test]
fn claude_cost_follows_the_cost_file_and_the_larger_cost_state() {
    let setup = Setup::new("claude-cost");
    let id = "11111111-2222-3333-4444-666666666666";
    let transcript = setup
        .dir
        .join("claude/projects/C--work-project")
        .join(format!("{id}.jsonl"));
    let fixture = std::fs::read_to_string(format!("{FIX}/claude-transcript-01.jsonl")).unwrap();
    append(&transcript, &fixture);
    let now = nuff_pulse::util::now();
    let cost_file = setup
        .dir
        .join("pulse/sessions")
        .join(format!("claude-{id}.cost.json"));
    let write_cost = |t: f64, usd: f64| {
        std::fs::create_dir_all(cost_file.parent().unwrap()).unwrap();
        std::fs::write(
            &cost_file,
            format!(
                r#"{{"v":1,"t":{t},"runtime":"claude","session_id":"{id}","usd":{usd}}}{}"#,
                "\n"
            ),
        )
        .unwrap();
        // Settled, so a stamp taken now is trusted.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&cost_file)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(10))
            .unwrap();
    };
    let k = key(Runtime::Claude, id);
    let cost = |e: &Engine| e.model.row(&k, &e.model.sessions[&k], now).cost.usd;

    let mut e = setup.engine();
    e.start(now);
    assert_eq!(cost(&e), None);

    // Session start writes $0: no cost shown.
    write_cost(now, 0.0);
    e.poll(now + 61.0);
    assert_eq!(cost(&e), None);

    write_cost(now + 1.0, 1.25);
    e.poll(now + 122.0);
    assert_eq!(cost(&e), Some(1.25));

    write_cost(now + 2.0, 2.5);
    e.poll(now + 183.0);
    assert_eq!(cost(&e), Some(2.5));

    // The same file's newest content wins even when the clock was set back.
    write_cost(now - 100.0, 0.5);
    e.poll(now + 244.0);
    assert_eq!(cost(&e), Some(0.5));

    // A mid-write file keeps the last cost.
    std::fs::write(&cost_file, r#"{"v":1,"t":1,"runtime":"cla"#).unwrap();
    e.poll(now + 305.0);
    assert_eq!(cost(&e), Some(0.5));

    // The session exits and later resumes: `cost-state` and the Cost File
    // count one total, the larger is the newer.
    append(
        &transcript,
        &format!(
            r#"{{"type":"cost-state","sessionId":"{id}","totalCostUSD":3.75}}{}"#,
            "\n"
        ),
    );
    e.poll(now + 366.0);
    assert_eq!(cost(&e), Some(3.75));
}

#[test]
fn a_stale_cost_file_in_another_root_does_not_win() {
    let setup = Setup::new("claude-cost-roots");
    let id = "11111111-2222-3333-4444-777777777777";
    let now = nuff_pulse::util::now();
    // The session's transcript: a Cost File alone is not a session.
    append(
        &setup
            .dir
            .join("claude/projects/C--work-project")
            .join(format!("{id}.jsonl")),
        &std::fs::read_to_string(format!("{FIX}/claude-transcript-01.jsonl")).unwrap(),
    );
    let write = |dir: &str, t: f64, usd: f64| {
        let p = setup
            .dir
            .join(dir)
            .join("sessions")
            .join(format!("claude-{id}.cost.json"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!(r#"{{"v":1,"t":{t},"runtime":"claude","session_id":"{id}","usd":{usd}}}"#),
        )
        .unwrap();
    };
    write("pulse", now, 2.5);
    write("pulse-old", now - 100.0, 9.0);
    let mut roots = setup.roots();
    // Read after the default root, as an extra root would be.
    roots.push(Root {
        kind: RootKind::Pulse,
        path: setup.dir.join("pulse-old"),
        origin: Origin::Local,
        poll: false,
    });
    let opts = Options {
        watch: false,
        probe: Box::new(|| Box::new(FakeProbe(World::default()))),
    };
    let mut e = Engine::new(roots, opts);
    e.start(now);
    let k = key(Runtime::Claude, id);
    assert_eq!(e.model.sessions[&k].live_cost.map(|c| c.usd), Some(2.5));
}

#[test]
fn housekeeping_deletes_cost_files_with_their_session() {
    let setup = Setup::new("housekeeping-cost");
    let sessions = setup.dir.join("pulse/sessions");
    let mk = |name: &str, body: &str, age_h: u64| {
        let p = sessions.join(name);
        append(&p, body);
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_h * 3600))
            .unwrap();
        p
    };
    let line = |id: &str, state: &str| {
        format!(
            r#"{{"v":1,"t":1,"runtime":"claude","session_id":"{id}","state":"{state}"}}{}"#,
            "\n"
        )
    };
    let cost =
        |id: &str| format!(r#"{{"v":1,"t":1,"runtime":"claude","session_id":"{id}","usd":1}}"#);
    // Ended a day ago: both go.
    let ended_hooks = mk("claude-a.hooks.jsonl", &line("a", "ended"), 25);
    let ended_cost = mk("claude-a.cost.json", &cost("a"), 25);
    // Still running (idle a day): the Cost File stays.
    mk("claude-b.hooks.jsonl", &line("b", "done"), 25);
    let live_cost = mk("claude-b.cost.json", &cost("b"), 25);
    // No Pulse File at all: it goes after a day, not before.
    let orphan_old = mk("claude-c.cost.json", &cost("c"), 25);
    let orphan_new = mk("claude-d.cost.json", &cost("d"), 1);
    let mut e = setup.engine();
    e.housekeeping(nuff_pulse::util::now());
    assert!(!ended_hooks.exists());
    assert!(!ended_cost.exists());
    assert!(live_cost.exists());
    assert!(!orphan_old.exists());
    assert!(orphan_new.exists());
}

#[test]
fn housekeeping_deletes_old_ended_pulse_files_only() {
    let setup = Setup::new("housekeeping");
    let sessions = setup.dir.join("pulse/sessions");
    let mk = |name: &str, state: &str, age_h: u64| {
        let p = sessions.join(name);
        append(
            &p,
            &format!(
                r#"{{"v":1,"t":1,"runtime":"claude","session_id":"a","state":"{state}"}}{}"#,
                "\n"
            ),
        );
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_h * 3600))
            .unwrap();
        p
    };
    let old_ended = mk("claude-a.hooks.jsonl", "ended", 25);
    let old_done = mk("claude-b.hooks.jsonl", "done", 25);
    let new_ended = mk("claude-c.hooks.jsonl", "ended", 1);
    let ancient = mk("claude-d.hooks.jsonl", "done", 24 * 8);
    let other = mk("notes.txt", "ended", 25 * 8);
    let mut e = setup.engine();
    e.housekeeping(nuff_pulse::util::now());
    assert!(!old_ended.exists());
    assert!(old_done.exists());
    assert!(new_ended.exists());
    assert!(!ancient.exists());
    assert!(other.exists());
}

#[test]
fn claude_liveness_by_agent_pid_or_status_pid() {
    use nuff_pulse::claude::ClaudeStatus;
    use nuff_pulse::engine::claude_liveness;
    use nuff_pulse::model::Liveness;
    use nuff_pulse::pulse::{HookState, parse_line};
    let mut hooks = HookState::default();
    // The hook plugin on this machine writes its system's `host.os`.
    hooks.apply(&parse_line(&format!(r#"{{"v":1,"t":1,"runtime":"claude","session_id":"a","host":{{"os":"{}","agent_pid":900,"agent_started":1.0}}}}"#, nuff_pulse::util::NATIVE_OS)).unwrap());
    let status = ClaudeStatus::parse(
        r#"{"pid":901,"sessionId":"a","status":"busy","statusUpdatedAt":1000}"#,
    )
    .unwrap();
    let probe = |alive: &[(u32, bool)]| {
        FakeProbe(World {
            alive: alive.iter().copied().collect(),
            holds: HashMap::new(),
            holds_hidden: false,
        })
    };
    assert_eq!(
        claude_liveness(&probe(&[(900, true)]), &hooks, Some(&status)),
        Liveness::Live
    );
    assert_eq!(
        claude_liveness(&probe(&[(901, true)]), &hooks, Some(&status)),
        Liveness::Live
    );
    assert_eq!(
        claude_liveness(&probe(&[]), &hooks, Some(&status)),
        Liveness::NotLive
    );
    assert_eq!(
        claude_liveness(&probe(&[]), &HookState::default(), None),
        Liveness::Unknown
    );
    // Linux pids from WSL hook lines are never looked up among local processes.
    let mut wsl = HookState::default();
    wsl.apply(&parse_line(r#"{"v":1,"t":1,"runtime":"claude","session_id":"a","host":{"os":"wsl","agent_pid":900}}"#).unwrap());
    assert_eq!(
        claude_liveness(&probe(&[(900, true)]), &wsl, None),
        Liveness::Unknown
    );
}

#[test]
fn roots_change_keeps_offsets_and_ends_stopped_wsl_sessions() {
    let setup = Setup::new("roots");
    let events = copy_copilot_fixture(&setup, "vscode", VSCODE_ID, None);
    // The same folder, seen as a WSL distro's root.
    let wsl_dir = setup.dir.join("wsl-copilot");
    let wsl_session = wsl_dir.join("session-state").join("wsl-1");
    std::fs::create_dir_all(&wsl_session).unwrap();
    std::fs::copy(&events, wsl_session.join("events.jsonl")).unwrap();
    let wsl_root = Root {
        kind: RootKind::Copilot,
        path: wsl_dir,
        origin: Origin::Wsl("Ubuntu".into()),
        poll: true,
    };

    let t = parse_iso("2025-11-24T16:01:00Z").unwrap();
    let mut e = setup.engine();
    e.start(t);
    let windows = key(Runtime::Copilot, VSCODE_ID);
    let wsl = SessionKey {
        runtime: Runtime::Copilot,
        origin: Origin::Wsl("Ubuntu".into()),
        id: "wsl-1".into(),
    };
    assert!(!e.model.sessions.contains_key(&wsl));

    // The distro starts: its root is added and read.
    let mut with_wsl = setup.roots();
    with_wsl.push(wsl_root);
    e.set_roots(with_wsl.clone(), t);
    assert!(e.model.sessions.contains_key(&wsl));
    let before = e.model.sessions[&windows]
        .copilot
        .as_ref()
        .unwrap()
        .last_write_t;

    // It stops: its sessions end; the Windows log is not read again.
    e.set_roots(setup.roots(), t + 1.0);
    let row = e.model.row(&wsl, &e.model.sessions[&wsl], t + 1.0);
    assert_eq!(row.state, Display::Ended);
    assert_eq!(
        e.model.sessions[&windows]
            .copilot
            .as_ref()
            .unwrap()
            .last_write_t,
        before
    );
    // Only the WSL session was marked not live by the change.
    assert_eq!(e.model.sessions[&wsl].live_t, t + 1.0);
    assert_ne!(e.model.sessions[&windows].live_t, t + 1.0);
    assert!(!e.poll(t + 1.5), "nothing new to read");

    // The distro runs again: its session is read again and no longer ended
    // by the earlier stop (the fixture's own shutdown still ends it, so
    // check the flags).
    e.set_roots(with_wsl, t + 2.0);
    let s = &e.model.sessions[&wsl];
    assert!(!s.root_gone);
    assert_eq!(s.live, nuff_pulse::model::Liveness::Unknown);
}

/// macOS shows no held `.hold`: the pids of the `.hold` and `.lock` files
/// decide, and a folder without either is unknown, not ended.
#[test]
fn copilot_liveness_by_pid_where_holds_are_hidden() {
    use nuff_pulse::engine::copilot_liveness;
    use nuff_pulse::model::Liveness;
    let s = Setup::new("mac-liveness");
    let dir = s.copilot_dir("abc");
    std::fs::create_dir_all(&dir).unwrap();
    let mut w = World {
        holds_hidden: true,
        ..World::default()
    };
    let probe = |w: &World| FakeProbe(w.clone());
    assert_eq!(copilot_liveness(&probe(&w), &dir).0, Liveness::Unknown);
    // Windows: no `.hold` in an existing folder means the session ended.
    w.holds_hidden = false;
    assert_eq!(copilot_liveness(&probe(&w), &dir).0, Liveness::NotLive);
    w.holds_hidden = true;

    std::fs::write(dir.join("inuse.31.lock"), "").unwrap();
    assert_eq!(copilot_liveness(&probe(&w), &dir).0, Liveness::NotLive);
    w.alive.insert(31, true);
    let (live, pid, _) = copilot_liveness(&probe(&w), &dir);
    assert_eq!((live, pid), (Liveness::Live, Some(31)));

    w.alive.clear();
    std::fs::write(dir.join("inuse.32.hold"), "").unwrap();
    w.holds.insert(dir.join("inuse.32.hold"), Hold::Present);
    assert_eq!(copilot_liveness(&probe(&w), &dir).0, Liveness::NotLive);
    w.alive.insert(32, true);
    let (live, pid, _) = copilot_liveness(&probe(&w), &dir);
    assert_eq!((live, pid), (Liveness::Live, Some(32)));
    let _ = std::fs::remove_dir_all(&s.dir);
}

// ---- FreeHand ----

const FH_ID: &str = "20261214-193000-abc123";

fn write_json(p: &Path, v: &serde_json::Value) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, serde_json::to_string_pretty(v).unwrap()).unwrap();
}

fn set_modified(p: &Path, t: f64) {
    let mut o = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS (folders too)
        o.access_mode(0x100).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    o.read(true);
    o.open(p)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs_f64(t))
        .unwrap();
}

/// A journal record as FreeHand writes it (Python's default separators).
fn record(ts: f64, turn: u64, kind: &str, extra: serde_json::Value) -> String {
    let mut v = serde_json::json!({"ts": ts, "turn": turn, "kind": kind});
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    serde_json::to_string(&v)
        .unwrap()
        .replace("\":", "\": ")
        .replace(",\"", ", \"")
        + "\n"
}

struct Fh {
    dir: PathBuf,
}

impl Fh {
    fn new(setup: &Setup, id: &str, interactive: bool) -> Fh {
        let dir = setup.freehand_dir(id);
        write_json(
            &dir.join("session.json"),
            &serde_json::json!({"id": id, "cwd": "/home/me/shop", "project": "/home/me/shop",
                "created": "2026-12-14T19:30:00+0000", "interactive": interactive}),
        );
        write_json(
            &dir.join("config.json"),
            &serde_json::json!({"model": "gpt-6", "reasoning_effort": "high", "context_window": 400000}),
        );
        Fh { dir }
    }
    fn journal(&self) -> PathBuf {
        self.dir.join("log").join("journal.jsonl")
    }
    fn config(&self, model: &str, provider: &str) {
        write_json(
            &self.dir.join("config.json"),
            &serde_json::json!({"model": model, "provider": provider}),
        );
    }
    fn add(&self, ts: f64, turn: u64, kind: &str, extra: serde_json::Value) {
        append(&self.journal(), &record(ts, turn, kind, extra));
    }
    fn meta(&self, turn: u64, status: &str, mtime: Option<f64>) {
        let p = self.dir.join(".state").join("meta.json");
        write_json(
            &p,
            &serde_json::json!({"turn": turn, "status": status, "last_context_tokens": 51234,
                "cost_usd": 0.25 * turn as f64, "cost_known": true}),
        );
        if let Some(t) = mtime {
            set_modified(&p, t);
        }
    }
}

fn fh_row(e: &Engine, id: &str, now: f64) -> nuff_pulse::model::Row {
    let rows = e.model.rows(now, 0.0);
    rows.into_iter()
        .find(|r| r.key.runtime == Runtime::Freehand && r.key.id == id)
        .expect("FreeHand row")
}

#[test]
fn freehand_interactive_session() {
    let setup = Setup::new("freehand");
    let fh = Fh::new(&setup, FH_ID, true);
    std::fs::create_dir_all(fh.dir.join("log")).unwrap();
    std::fs::write(fh.journal(), "").unwrap();
    let t0 = nuff_pulse::util::now() - 600.0;
    let mut e = setup.engine();
    e.start(t0);
    // FreeHand made the folder at start; no message yet.
    assert!(e.model.rows(t0, 0.0).is_empty());

    // The first message, with FreeHand's context block before it. The meta
    // still says `idle` from before (turn 0): it is old.
    fh.meta(0, "idle", None);
    fh.add(
        t0 + 1.0,
        0,
        "user",
        serde_json::json!({"text": "<context>\n<environment>\ncwd: /home/me/shop\n</environment>\n</context>\n\nFix the cart total\nand add a test", "images": 0}),
    );
    // Without change hints (off in tests) the next root scan finds it.
    let mut now = t0 + 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!(r.label, "Freehand");
    assert_eq!(r.state, Display::Working);
    assert_eq!(r.title, "Fix the cart total");
    assert_eq!(
        r.last_prompt.as_deref(),
        Some("Fix the cart total and add a test")
    );
    assert_eq!(r.workspace, "shop");
    assert_eq!(r.model.as_deref(), Some("gpt-6"));
    assert_eq!(r.effort.as_deref(), Some("high"));
    assert_eq!(r.context_window, Some(400_000));
    assert_eq!(r.resume_command, format!("freehand --resume {FH_ID}"));
    assert!(!r.cache_unknown);

    // A bash call that never gets a result (rejected arguments) stops being
    // the activity at the next model call.
    fh.add(
        t0 + 3.0,
        1,
        "model_call",
        serde_json::json!({"model": "gpt-6-mini", "request_model": "gpt-6", "input_tokens": 900}),
    );
    fh.add(
        t0 + 3.0,
        1,
        "tool_call",
        serde_json::json!({"tool": "bash", "args": "{\"command\": \"cargo test --all\", \"timeout_s\": -5}"}),
    );
    now += 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!(r.activity.as_deref(), Some("cargo test --all"));
    assert_eq!(r.model.as_deref(), Some("gpt-6-mini"));
    assert_eq!(
        (r.cache_expires, r.cache_unknown, r.focus_pid),
        (None, true, None)
    );
    fh.meta(1, "running", None);
    fh.add(
        t0 + 4.0,
        2,
        "model_call",
        serde_json::json!({"model": "gpt-6-mini"}),
    );
    fh.add(
        t0 + 4.0,
        2,
        "assistant",
        serde_json::json!({"text": "Fixed."}),
    );
    now += 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!((r.state, r.activity.as_deref()), (Display::Working, None));

    // The turn ends: `idle` for the last step. Its file time trails the
    // journal (another clock); FreeHand's turn counter decides.
    fh.meta(2, "idle", Some(t0 + 3.5));
    now += 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!((r.state, r.alert), (Display::Done, true));
    // serde_json parses floats to within one ulp.
    assert!((r.state_since - (t0 + 4.0)).abs() < 1e-6);
    assert_eq!(r.context, Some(51234));
    assert_eq!(r.cost.usd, Some(0.5));
    e.acknowledge(&r.key, now);
    // A rewrite while idle (`/rewind`, a model switch) raises nothing.
    fh.meta(2, "idle", None);
    now += 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!((r.state, r.alert), (Display::Idle, false));

    // Auto-titling.
    let mut info: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fh.dir.join("session.json")).unwrap())
            .unwrap();
    info["title"] = "Cart total fix".into();
    write_json(&fh.dir.join("session.json"), &info);

    // A new message: Working, although the meta still says `idle`.
    fh.add(
        now - 5.0,
        2,
        "user",
        serde_json::json!({"text": "Now the tax"}),
    );
    now += 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!(r.state, Display::Working);
    assert_eq!(r.title, "Cart total fix");
    assert_eq!(r.last_prompt.as_deref(), Some("Now the tax"));

    // The context fills up.
    fh.add(now - 2.0, 3, "model_call", serde_json::json!({}));
    fh.meta(3, "context_full", None);
    now += 61.0;
    e.poll(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!((r.state, r.alert), (Display::Error, true));
    assert_eq!(r.reason.as_deref(), Some("context_full"));
    assert_eq!(
        e.model.sessions[&r.key].live,
        nuff_pulse::model::Liveness::Unknown
    );
}

#[test]
fn freehand_exact_cache_model_switch_and_compaction() {
    let setup = Setup::new("freehand-exact-cache");
    let fh = Fh::new(&setup, FH_ID, true);
    let now = nuff_pulse::util::now().floor();
    fh.config("claude-opus-5.5", "copilot");
    // On startup, the latest request is between the head and a tail
    // anchored by a newer message that has not received a response.
    fh.add(
        now - 6.0,
        0,
        "user",
        serde_json::json!({"text":"x".repeat(70 * 1024)}),
    );
    fh.add(
        now - 5.0,
        1,
        "model_call",
        serde_json::json!({"model":"claude-opus-5.5","cache_expires_at":now + 295.25}),
    );
    fh.add(
        now - 3.0,
        1,
        "tool_result",
        serde_json::json!({"output":"x".repeat(400 * 1024)}),
    );
    fh.add(now - 1.0, 1, "user", serde_json::json!({"text":"Next"}));
    let mut e = setup.engine();
    e.start(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!(
        (r.cache_expires, r.cache_ttl, r.cache_unknown),
        (Some(now + 295.25), None, false)
    );

    fh.config("gpt-6", "copilot");
    e.poll(now + 61.0);
    let r = fh_row(&e, FH_ID, now + 61.0);
    assert_eq!((r.cache_expires, r.cache_unknown), (None, false));

    fh.config("claude-opus-5.5", "copilot");
    fh.add(now + 62.0, 1, "model_call",
        serde_json::json!({"purpose":"compaction","model":"claude-opus-5.5","cache_expires_at":now + 362.0}));
    e.poll(now + 122.0);
    let r = fh_row(&e, FH_ID, now + 122.0);
    assert_eq!((r.cache_expires, r.cache_unknown), (None, false));

    fh.add(
        now + 123.0,
        2,
        "model_call",
        serde_json::json!({"model":"claude-opus-5.5","cache_expires_at":now + 423.0}),
    );
    e.poll(now + 183.0);
    let r = fh_row(&e, FH_ID, now + 183.0);
    assert_eq!(r.cache_expires, Some(now + 423.0));
}

#[test]
fn freehand_anthropic_cache_refresh() {
    let setup = Setup::new("freehand-anthropic");
    let fh = Fh::new(&setup, FH_ID, true);
    let now = nuff_pulse::util::now().floor();
    fh.config("claude-opus-5.5", "anthropic");
    fh.add(
        now - 5.0,
        1,
        "model_call",
        serde_json::json!({"model":"claude-opus-5.5","latency_s":10.5}),
    );
    let mut e = setup.engine();
    e.start(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!(
        (r.cache_expires, r.cache_ttl, r.cache_unknown),
        (Some(now + 284.5), Some(300.0), false)
    );

    fh.add(
        now + 225.0,
        1,
        "cache_keepalive",
        serde_json::json!({"ok":true,"hit":true}),
    );
    fh.add(
        now + 230.0,
        1,
        "cache_keepalive",
        serde_json::json!({"ok":false,"status":"error"}),
    );
    e.poll(now + 231.0);
    let r = fh_row(&e, FH_ID, now + 231.0);
    assert_eq!(
        (r.cache_expires, r.cache_ttl, r.cache_unknown),
        (Some(now + 525.0), Some(300.0), false)
    );
}

#[test]
fn freehand_unknown_cache_and_billed_cost() {
    let setup = Setup::new("freehand-credits");
    let fh = Fh::new(&setup, FH_ID, true);
    let now = nuff_pulse::util::now().floor();
    fh.config("gpt-6", "copilot");
    fh.add(
        now - 5.0,
        1,
        "model_call",
        serde_json::json!({"model":"gpt-6","nano_aiu":6500000000u64}),
    );
    let meta = fh.dir.join(".state").join("meta.json");
    write_json(
        &meta,
        &serde_json::json!({"cost_usd":0.50,"cost_known":false,"nano_aiu":6500000000u64}),
    );
    let mut e = setup.engine();
    e.start(now);
    let r = fh_row(&e, FH_ID, now);
    assert_eq!(
        (r.cache_expires, r.cache_ttl, r.cache_unknown),
        (None, None, true)
    );
    assert_eq!((r.cost.usd, r.cost.nano_aiu), (None, Some(6_500_000_000)));
    assert_eq!(nuff_pulse::fmt::cost_detail(&r), "$0.07 (6.5 AI credits)");

    write_json(
        &meta,
        &serde_json::json!({"cost_usd":0.50,"nano_aiu":6500000000u64}),
    );
    e.poll(now + 61.0);
    let r = fh_row(&e, FH_ID, now + 61.0);
    assert_eq!(r.cost.usd, Some(0.50));
    assert_eq!(nuff_pulse::fmt::cost(&r), "$0.07");

    write_json(&meta, &serde_json::json!({"cost_usd":0.50,"nano_aiu":null}));
    e.poll(now + 122.0);
    let r = fh_row(&e, FH_ID, now + 122.0);
    assert_eq!(r.cost.nano_aiu, None);
    assert_eq!(
        nuff_pulse::fmt::cost_detail(&r),
        "$0.50 (API list-price estimate)"
    );

    write_json(
        &meta,
        &serde_json::json!({"cost_usd":0.50,"cost_known":false,"nano_aiu":null}),
    );
    e.poll(now + 183.0);
    let r = fh_row(&e, FH_ID, now + 183.0);
    assert_eq!(nuff_pulse::fmt::cost_usd(&r), None);
}

#[test]
fn freehand_headless_run() {
    let setup = Setup::new("freehand-headless");
    let fh = Fh::new(&setup, FH_ID, false);
    std::fs::write(
        fh.dir.join("task.md"),
        "<context>\n<environment>x</environment>\n</context>\n\nWrite the release notes\nfor 1.4\n",
    )
    .unwrap();
    let t0 = nuff_pulse::util::now() - 600.0;
    // A headless run journals no message: its first record is a model call.
    fh.add(t0, 1, "model_call", serde_json::json!({"model": "gpt-6"}));
    let mut e = setup.engine();
    e.start(t0 + 1.0);
    let r = fh_row(&e, FH_ID, t0 + 1.0);
    assert_eq!(r.state, Display::Working);
    assert_eq!(r.title, "Write the release notes");
    assert_eq!(r.last_prompt.as_deref(), Some("Write the release notes"));
    // Ctrl-C.
    fh.add(
        t0 + 2.0,
        1,
        "finish",
        serde_json::json!({"status": "interrupted", "summary": ""}),
    );
    fh.meta(1, "interrupted", None);
    e.poll(t0 + 62.0);
    let r = fh_row(&e, FH_ID, t0 + 62.0);
    assert_eq!(
        (r.state, r.reason.as_deref()),
        (Display::Done, Some("aborted"))
    );
}

#[test]
fn freehand_deleted_session_disappears_and_old_folders_are_not_read() {
    for polled in [false, true] {
        let setup = Setup::new(if polled {
            "freehand-del-poll"
        } else {
            "freehand-del"
        });
        let t0 = nuff_pulse::util::now() - 600.0;
        let fh = Fh::new(&setup, FH_ID, true);
        fh.add(t0, 0, "user", serde_json::json!({"text": "hello"}));
        // A session from three days ago, never pruned by FreeHand: its
        // folder is not looked into.
        let old = Fh::new(&setup, "20261211-080000-0ld000", true);
        old.add(t0, 0, "user", serde_json::json!({"text": "old"}));
        set_modified(&old.dir, t0 - 3.0 * 86400.0);
        let mut e = setup.engine();
        if polled {
            let mut roots = setup.roots();
            roots.iter_mut().for_each(|r| r.poll = true);
            e.set_roots(roots, t0);
        }
        e.start(t0 + 1.0);
        let rows = e.model.rows(t0 + 1.0, 0.0);
        assert_eq!(rows.len(), 1, "polled: {polled}");
        assert_eq!(rows[0].key.id, FH_ID);

        // Moved to FreeHand's trash.
        let trash = setup.dir.join("freehand").join("trash").join(FH_ID);
        std::fs::create_dir_all(trash.parent().unwrap()).unwrap();
        std::fs::rename(&fh.dir, &trash).unwrap();
        assert!(e.poll(t0 + 62.0));
        assert!(e.model.rows(t0 + 62.0, 0.0).is_empty());

        // Restored and used again.
        std::fs::rename(&trash, &fh.dir).unwrap();
        fh.add(t0 + 70.0, 1, "user", serde_json::json!({"text": "back"}));
        e.poll(t0 + 124.0);
        let r = fh_row(&e, FH_ID, t0 + 124.0);
        assert_eq!(r.last_prompt.as_deref(), Some("back"));
    }
}
