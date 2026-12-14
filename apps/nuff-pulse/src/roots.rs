//! Where session files live and what each file is.

use crate::model::{Origin, Runtime};
use crate::pulse;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// `~/.claude`: `projects/<enc-cwd>/<id>.jsonl`, `sessions/<pid>.json`.
    Claude,
    /// `~/.copilot`: `session-state/<id>/{events.jsonl,workspace.yaml,inuse.<pid>.hold}`.
    Copilot,
    /// `~/.nuff-pulse`: `sessions/<runtime>-<id>.hooks.jsonl`, `sessions/claude-<id>.cost.json`.
    Pulse,
    /// `~/.freehand`: `sessions/<id>/{session.json,config.json,task.md,.state/meta.json,log/journal.jsonl}`.
    Freehand,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Root {
    pub kind: RootKind,
    pub path: PathBuf,
    pub origin: Origin,
    /// Polled instead of watched (roots across the WSL boundary).
    pub poll: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FileRef {
    ClaudeTranscript(String),
    ClaudeStatus(u32),
    CopilotEvents(String),
    CopilotWorkspace(String),
    /// `inuse.<pid>.lock` or `inuse.<pid>.hold` of a session.
    CopilotLock(String),
    Pulse(Runtime, String),
    /// nuff-pulse-cc's Cost File of a Claude session.
    PulseCost(String),
    /// A FreeHand session's `log/journal.jsonl`.
    FreehandJournal(String),
    /// `session.json`.
    FreehandInfo(String),
    /// `config.json`.
    FreehandConfig(String),
    /// `.state/meta.json`.
    FreehandMeta(String),
    /// `task.md` of a headless run.
    FreehandTask(String),
}

impl FileRef {
    pub fn is_log(&self) -> bool {
        matches!(
            self,
            FileRef::ClaudeTranscript(_)
                | FileRef::CopilotEvents(_)
                | FileRef::Pulse(..)
                | FileRef::FreehandJournal(_)
        )
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The local roots: `CLAUDE_CONFIG_DIR` or `~/.claude`, `COPILOT_HOME` or
/// `~/.copilot`, `FREEHAND_HOME` or `~/.freehand`, and `~/.nuff-pulse`.
pub fn default_roots() -> Vec<Root> {
    let mut roots = Vec::new();
    let home = home();
    let mut add = |kind, path: Option<PathBuf>| {
        if let Some(path) = path {
            roots.push(Root {
                kind,
                path,
                origin: Origin::Local,
                poll: false,
            });
        }
    };
    add(
        RootKind::Claude,
        env_dir("CLAUDE_CONFIG_DIR").or(home.as_ref().map(|h| h.join(".claude"))),
    );
    add(
        RootKind::Copilot,
        env_dir("COPILOT_HOME").or(home.as_ref().map(|h| h.join(".copilot"))),
    );
    add(
        RootKind::Freehand,
        env_dir("FREEHAND_HOME").or(home.as_ref().map(|h| h.join(".freehand"))),
    );
    add(
        RootKind::Pulse,
        home.as_ref().map(|h| h.join(".nuff-pulse")),
    );
    roots
}

/// Directories to watch for a root, with recursion.
pub fn watch_dirs(root: &Root) -> Vec<(PathBuf, bool)> {
    match root.kind {
        RootKind::Claude => vec![
            (root.path.join("projects"), true),
            (root.path.join("sessions"), false),
        ],
        RootKind::Copilot => vec![(root.path.join("session-state"), true)],
        RootKind::Pulse => vec![(root.path.join("sessions"), false)],
        RootKind::Freehand => vec![(root.path.join("sessions"), true)],
    }
}

fn is_session_id(s: &str) -> bool {
    pulse::valid_id(s)
}

/// What `path` is inside `root`, if it is a file nuff-pulse reads.
pub fn classify(root: &Root, path: &Path) -> Option<FileRef> {
    let rel = path.strip_prefix(&root.path).ok()?;
    let parts: Vec<&str> = rel.iter().map(|c| c.to_str()).collect::<Option<_>>()?;
    match (root.kind, parts.as_slice()) {
        (RootKind::Claude, ["projects", _, file]) => {
            let id = file.strip_suffix(".jsonl")?;
            is_session_id(id).then(|| FileRef::ClaudeTranscript(id.to_string()))
        }
        (RootKind::Claude, ["sessions", file]) => {
            let pid = file.strip_suffix(".json")?.parse().ok()?;
            Some(FileRef::ClaudeStatus(pid))
        }
        (RootKind::Copilot, ["session-state", id, file]) if is_session_id(id) => {
            let id = id.to_string();
            match *file {
                "events.jsonl" => Some(FileRef::CopilotEvents(id)),
                "workspace.yaml" => Some(FileRef::CopilotWorkspace(id)),
                f if lock_pid(f).is_some() => Some(FileRef::CopilotLock(id)),
                _ => None,
            }
        }
        (RootKind::Pulse, ["sessions", file]) => match pulse::parse_file_name(file) {
            Some((rt, id)) => Some(FileRef::Pulse(rt, id)),
            None => pulse::parse_cost_file_name(file).map(FileRef::PulseCost),
        },
        (RootKind::Freehand, ["sessions", id, rest @ ..]) if is_session_id(id) => {
            let id = id.to_string();
            match rest {
                ["session.json"] => Some(FileRef::FreehandInfo(id)),
                ["config.json"] => Some(FileRef::FreehandConfig(id)),
                ["task.md"] => Some(FileRef::FreehandTask(id)),
                [".state", "meta.json"] => Some(FileRef::FreehandMeta(id)),
                ["log", "journal.jsonl"] => Some(FileRef::FreehandJournal(id)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `inuse.1234.hold` / `inuse.1234.lock` → 1234.
pub fn lock_pid(file: &str) -> Option<u32> {
    let rest = file.strip_prefix("inuse.")?;
    let num = rest
        .strip_suffix(".hold")
        .or_else(|| rest.strip_suffix(".lock"))?;
    num.parse().ok()
}

/// A Copilot session's folder.
pub fn copilot_dir(root: &Root, id: &str) -> PathBuf {
    root.path.join("session-state").join(id)
}

/// A FreeHand session's folder.
pub fn freehand_dir(root: &Root, id: &str) -> PathBuf {
    root.path.join("sessions").join(id)
}

/// The files nuff-pulse reads in a FreeHand session folder.
pub fn freehand_files(dir: &Path, id: &str) -> [(PathBuf, FileRef); 5] {
    let id = id.to_string();
    [
        (
            dir.join("log").join("journal.jsonl"),
            FileRef::FreehandJournal(id.clone()),
        ),
        (dir.join("session.json"), FileRef::FreehandInfo(id.clone())),
        (dir.join("config.json"), FileRef::FreehandConfig(id.clone())),
        (
            dir.join(".state").join("meta.json"),
            FileRef::FreehandMeta(id.clone()),
        ),
        (dir.join("task.md"), FileRef::FreehandTask(id)),
    ]
}

/// Every readable file of a root with its modification time (Unix seconds).
/// FreeHand session folders unchanged since `keep_since` are not looked into:
/// FreeHand never prunes its sessions.
pub fn list(root: &Root, keep_since: f64) -> Vec<(PathBuf, FileRef, f64)> {
    // Across the WSL boundary every file system call is a round trip, so a
    // polled root takes types and times from the directory listing itself.
    // Local roots ask each file: NTFS updates a listing's times lazily.
    let poll = root.poll;
    let mtime = |e: &std::fs::DirEntry| {
        // A listing's metadata describes a link itself, not its target.
        let link = e.file_type().is_ok_and(|t| t.is_symlink());
        let m = if poll && !link {
            e.metadata()
        } else {
            std::fs::metadata(e.path())
        };
        m.and_then(|m| m.modified())
            .map(crate::util::unix)
            .unwrap_or(0.0)
    };
    let entries = |p: &Path| std::fs::read_dir(p).into_iter().flatten().flatten();
    let is_dir = |e: &std::fs::DirEntry| match e.file_type() {
        Ok(t) if t.is_symlink() => e.path().is_dir(),
        Ok(t) => t.is_dir(),
        Err(_) => false,
    };
    let mut out = Vec::new();
    let mut push = |e: &std::fs::DirEntry| {
        let p = e.path();
        if let Some(fr) = classify(root, &p) {
            let t = mtime(e);
            out.push((p, fr, t));
        }
    };
    match root.kind {
        RootKind::Claude => {
            for project in entries(&root.path.join("projects")).filter(is_dir) {
                entries(&project.path())
                    .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
                    .for_each(|e| push(&e));
            }
            entries(&root.path.join("sessions")).for_each(|e| push(&e));
        }
        RootKind::Copilot => {
            for session in entries(&root.path.join("session-state")).filter(is_dir) {
                entries(&session.path())
                    .filter(|e| {
                        e.file_name() == "events.jsonl" || e.file_name() == "workspace.yaml"
                    })
                    .for_each(|e| push(&e));
            }
        }
        RootKind::Pulse => entries(&root.path.join("sessions")).for_each(|e| push(&e)),
        RootKind::Freehand => {
            // Each step replaces `transcript.json` through a temporary file
            // in the folder, so an active session's folder is recent.
            for session in entries(&root.path.join("sessions")).filter(is_dir) {
                let name = session.file_name();
                let Some(id) = name.to_str().filter(|id| is_session_id(id)) else {
                    continue;
                };
                if mtime(&session) < keep_since {
                    continue;
                }
                for (p, fr) in freehand_files(&session.path(), id) {
                    if let Ok(t) = std::fs::metadata(&p).and_then(|m| m.modified()) {
                        out.push((p, fr, crate::util::unix(t)));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(kind: RootKind) -> Root {
        Root {
            kind,
            path: PathBuf::from("/r"),
            origin: Origin::Local,
            poll: false,
        }
    }

    #[test]
    fn classifies_files() {
        let c = root(RootKind::Claude);
        assert_eq!(
            classify(&c, Path::new("/r/projects/D--x/0b1c-22.jsonl")),
            Some(FileRef::ClaudeTranscript("0b1c-22".into()))
        );
        assert_eq!(
            classify(
                &c,
                Path::new("/r/projects/D--x/abc/subagents/agent-1.jsonl")
            ),
            None
        );
        assert_eq!(
            classify(&c, Path::new("/r/sessions/16624.json")),
            Some(FileRef::ClaudeStatus(16624))
        );
        assert_eq!(classify(&c, Path::new("/r/sessions/16624.abc.key")), None);
        let k = root(RootKind::Copilot);
        assert_eq!(
            classify(&k, Path::new("/r/session-state/ab-1/events.jsonl")),
            Some(FileRef::CopilotEvents("ab-1".into()))
        );
        assert_eq!(
            classify(&k, Path::new("/r/session-state/ab-1/workspace.yaml")),
            Some(FileRef::CopilotWorkspace("ab-1".into()))
        );
        assert_eq!(
            classify(&k, Path::new("/r/session-state/ab-1/inuse.49592.hold")),
            Some(FileRef::CopilotLock("ab-1".into()))
        );
        assert_eq!(
            classify(&k, Path::new("/r/session-state/ab-1/session.db")),
            None
        );
        let p = root(RootKind::Pulse);
        assert_eq!(
            classify(&p, Path::new("/r/sessions/copilot-ab-1.hooks.jsonl")),
            Some(FileRef::Pulse(Runtime::Copilot, "ab-1".into()))
        );
        assert_eq!(
            classify(&p, Path::new("/r/sessions/claude-ab-1.cost.json")),
            Some(FileRef::PulseCost("ab-1".into()))
        );
        assert_eq!(
            classify(&p, Path::new("/r/sessions/claude-ab-1.cost.tmp")),
            None
        );
        let f = root(RootKind::Freehand);
        let id = "20261214-193000-abc123";
        for (rel, want) in [
            (
                "log/journal.jsonl",
                Some(FileRef::FreehandJournal(id.into())),
            ),
            ("session.json", Some(FileRef::FreehandInfo(id.into()))),
            ("config.json", Some(FileRef::FreehandConfig(id.into()))),
            ("task.md", Some(FileRef::FreehandTask(id.into()))),
            (".state/meta.json", Some(FileRef::FreehandMeta(id.into()))),
            ("log/outputs/t001_c1.txt", None),
            ("transcript.json", None),
            (".state/transcript.last_good.json", None),
        ] {
            let p = PathBuf::from(format!("/r/sessions/{id}/{rel}"));
            assert_eq!(classify(&f, &p), want, "{rel}");
        }
        assert_eq!(classify(&f, Path::new("/r/trash/x/session.json")), None);
        assert_eq!(lock_pid("inuse.12.lock"), Some(12));
        assert_eq!(lock_pid("inuse.x.lock"), None);
    }

    /// Sets a folder's modification time (Windows opens folders only with
    /// backup semantics).
    pub(crate) fn set_dir_modified(dir: &Path, t: std::time::SystemTime) {
        let mut o = std::fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS
            o.access_mode(0x100).custom_flags(0x0200_0000);
        }
        #[cfg(not(windows))]
        o.read(true);
        o.open(dir).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn lists_files_watched_and_polled() {
        let base = std::env::temp_dir().join(format!("nuff-pulse-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mk = |rel: &str| {
            let p = base.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "{}").unwrap();
        };
        mk("c/projects/D--x/0b1c-22.jsonl");
        mk("c/projects/D--x/notes.txt");
        mk("c/sessions/16624.json");
        mk("k/session-state/ab-1/events.jsonl");
        mk("k/session-state/ab-1/workspace.yaml");
        mk("k/session-state/ab-1/session.db");
        mk("p/sessions/copilot-ab-1.hooks.jsonl");
        mk("p/sessions/claude-cd-2.cost.json");
        mk("f/sessions/s-1/session.json");
        mk("f/sessions/s-1/log/journal.jsonl");
        mk("f/sessions/s-1/log/outputs/t001_c1.txt");
        mk("f/sessions/s-1/.state/meta.json");
        mk("f/sessions/s-1/transcript.json");
        mk("f/sessions/s-2/session.json");
        mk("f/trash/s-3/session.json");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86400);
        set_dir_modified(&base.join("f/sessions/s-2"), old);
        let keep_since = crate::util::unix(old) + 3600.0;
        for poll in [false, true] {
            let r = |kind, dir: &str| Root {
                kind,
                path: base.join(dir),
                origin: Origin::Local,
                poll,
            };
            let names = |root: Root| {
                let mut v: Vec<FileRef> = list(&root, keep_since)
                    .into_iter()
                    .inspect(|(_, _, t)| assert!(*t > 0.0))
                    .map(|(_, f, _)| f)
                    .collect();
                v.sort_by_key(|f| format!("{f:?}"));
                v
            };
            assert_eq!(
                names(r(RootKind::Claude, "c")),
                vec![
                    FileRef::ClaudeStatus(16624),
                    FileRef::ClaudeTranscript("0b1c-22".into())
                ]
            );
            assert_eq!(
                names(r(RootKind::Copilot, "k")),
                vec![
                    FileRef::CopilotEvents("ab-1".into()),
                    FileRef::CopilotWorkspace("ab-1".into())
                ]
            );
            assert_eq!(
                names(r(RootKind::Pulse, "p")),
                vec![
                    FileRef::Pulse(Runtime::Copilot, "ab-1".into()),
                    FileRef::PulseCost("cd-2".into())
                ]
            );
            // s-2's folder has not changed since before `keep_since`
            // (a polled listing on NTFS may still show its older time).
            let mut want = vec![
                FileRef::FreehandInfo("s-1".into()),
                FileRef::FreehandJournal("s-1".into()),
                FileRef::FreehandMeta("s-1".into()),
            ];
            let got = names(r(RootKind::Freehand, "f"));
            if poll && got.len() == 4 {
                want.insert(1, FileRef::FreehandInfo("s-2".into()));
            }
            assert_eq!(got, want);
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
