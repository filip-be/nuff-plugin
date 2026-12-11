//! Process facts for liveness and labels: Toolhelp32 and GetProcessTimes on
//! Windows, never WMI; libproc (`proc_pidinfo`) on macOS. On other systems
//! every query answers "unknown".

use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub exe: String,
}

/// Whether the owner of a Copilot `inuse.<pid>.hold` still holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Exclusive open failed with a sharing violation: someone holds it.
    Held,
    /// Exclusive open succeeded: a leftover nobody holds.
    Free,
    /// The file does not exist.
    Missing,
    /// The file exists, and this system cannot tell whether it is held
    /// (macOS: no sharing modes): its pid decides.
    Present,
    /// Any other error.
    Unknown,
}

/// Queries the liveness checks need; a trait so tests can fake processes.
pub trait Probe {
    /// `Some(true)` when `pid` runs and, if given, was created at `started`
    /// (Unix seconds, ±1 s); `Some(false)` when not; `None` when unknown.
    fn alive(&self, pid: u32, started: Option<f64>) -> Option<bool>;
    fn hold(&self, path: &Path) -> Hold;
    /// Whether this system shows a `.hold` that is held (Windows sharing
    /// modes); where it does not, a missing `.hold` proves nothing.
    fn holds_visible(&self) -> bool {
        true
    }
    /// Executable name of `pid` and of its parent.
    fn exe_and_parent(&self, pid: u32) -> Option<(String, Option<String>)>;
}

pub struct SystemProbe {
    procs: HashMap<u32, ProcInfo>,
}

impl SystemProbe {
    /// Takes one process snapshot; build a new probe for each check round.
    pub fn new() -> Self {
        SystemProbe { procs: snapshot() }
    }
}

impl Default for SystemProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl Probe for SystemProbe {
    fn alive(&self, pid: u32, started: Option<f64>) -> Option<bool> {
        if cfg!(not(any(windows, target_os = "macos"))) {
            return None;
        }
        let Some(created) = process_created(pid) else {
            // Runs, but its facts cannot be read (another user's): unknown.
            return if exists(pid) { None } else { Some(false) };
        };
        Some(started.is_none_or(|s| (s - created).abs() <= 1.0))
    }

    fn hold(&self, path: &Path) -> Hold {
        hold_state(path)
    }

    fn holds_visible(&self) -> bool {
        cfg!(windows)
    }

    fn exe_and_parent(&self, pid: u32) -> Option<(String, Option<String>)> {
        let p = self.procs.get(&pid)?;
        let parent = self.procs.get(&p.ppid).map(|x| x.exe.clone());
        Some((p.exe.clone(), parent))
    }
}

pub fn hold_state(path: &Path) -> Hold {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    #[cfg(target_os = "macos")]
    {
        return if path.exists() {
            Hold::Present
        } else {
            Hold::Missing
        };
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        return if path.exists() {
            Hold::Unknown
        } else {
            Hold::Missing
        };
    }
    #[allow(unreachable_code)]
    match o.open(path) {
        Ok(_) => Hold::Free,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Hold::Missing,
        Err(e) if e.raw_os_error() == Some(32) => Hold::Held, // ERROR_SHARING_VIOLATION
        Err(_) => Hold::Unknown,
    }
}

#[cfg(windows)]
pub fn snapshot() -> HashMap<u32, ProcInfo> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut out = HashMap::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            let len = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            let exe = String::from_utf16_lossy(&e.szExeFile[..len]);
            out.insert(
                e.th32ProcessID,
                ProcInfo {
                    pid: e.th32ProcessID,
                    ppid: e.th32ParentProcessID,
                    exe,
                },
            );
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

#[cfg(target_os = "macos")]
pub fn snapshot() -> HashMap<u32, ProcInfo> {
    let mut out = HashMap::new();
    unsafe {
        let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
        if n <= 0 {
            return out;
        }
        // Room for processes started between the two calls.
        let mut pids = vec![0 as libc::pid_t; n as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        let n = libc::proc_listallpids(pids.as_mut_ptr() as *mut libc::c_void, bytes);
        for &pid in pids.iter().take(n.max(0) as usize) {
            let Some(info) = bsd_info(pid as u32) else {
                continue;
            };
            out.insert(
                pid as u32,
                ProcInfo {
                    pid: pid as u32,
                    ppid: info.pbi_ppid,
                    exe: exe_name(pid as u32, &info),
                },
            );
        }
    }
    out
}

/// The BSD facts of a process (parent, name, start time); `None` when it
/// does not run, is a zombie or belongs to someone the caller cannot see.
#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    if pid == 0 {
        return None;
    }
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    const SZOMB: u32 = 5;
    (n == size && info.pbi_status != SZOMB).then_some(info)
}

/// The executable's file name (`Terminal`, `Code Helper (Plugin)`), else the
/// short command name.
#[cfg(target_os = "macos")]
fn exe_name(pid: u32, info: &libc::proc_bsdinfo) -> String {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len() as u32,
        )
    };
    if n > 0 {
        let path = String::from_utf8_lossy(&buf[..n as usize]).to_string();
        let name = crate::util::folder_name(&path);
        if !name.is_empty() {
            return name;
        }
    }
    let comm: Vec<u8> = info
        .pbi_comm
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&comm).to_string()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn snapshot() -> HashMap<u32, ProcInfo> {
    HashMap::new()
}

/// True when a process with this pid exists (even one the caller may not
/// inspect).
#[cfg(unix)]
fn exists(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn exists(_pid: u32) -> bool {
    false
}

/// Creation time (Unix seconds) of a running process; `None` when it does
/// not run or cannot be opened.
#[cfg(windows)]
pub fn process_created(pid: u32) -> Option<f64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut code = 0u32;
        let running = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        CloseHandle(h);
        if !running || !ok {
            return None;
        }
        let ticks = ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64;
        Some(crate::util::filetime_to_unix(ticks))
    }
}

#[cfg(target_os = "macos")]
pub fn process_created(pid: u32) -> Option<f64> {
    let info = bsd_info(pid)?;
    Some(info.pbi_start_tvsec as f64 + info.pbi_start_tvusec as f64 / 1e6)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn process_created(_pid: u32) -> Option<f64> {
    None
}

#[cfg(all(test, target_os = "macos"))]
mod mac_tests {
    use super::*;

    #[test]
    fn own_process_is_alive_with_matching_start() {
        let pid = std::process::id();
        let created = process_created(pid).unwrap();
        assert!((crate::util::now() - created).abs() < 3600.0);
        let p = SystemProbe::new();
        assert_eq!(p.alive(pid, Some(created)), Some(true));
        assert_eq!(p.alive(pid, Some(created - 100.0)), Some(false));
        let (exe, parent) = p.exe_and_parent(pid).unwrap();
        assert!(!exe.is_empty());
        assert!(parent.is_some());
    }

    #[test]
    fn hold_states() {
        let dir = std::env::temp_dir().join(format!("nuff-pulse-hold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("inuse.1.hold");
        assert_eq!(hold_state(&path), Hold::Missing);
        std::fs::write(&path, b"").unwrap();
        assert_eq!(hold_state(&path), Hold::Present);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn own_process_is_alive_with_matching_start() {
        let pid = std::process::id();
        let created = process_created(pid).unwrap();
        let p = SystemProbe::new();
        assert_eq!(p.alive(pid, Some(created)), Some(true));
        assert_eq!(p.alive(pid, Some(created - 100.0)), Some(false));
        assert!(
            p.exe_and_parent(pid)
                .unwrap()
                .0
                .to_ascii_lowercase()
                .ends_with(".exe")
        );
    }

    #[test]
    fn hold_states() {
        let dir = std::env::temp_dir().join(format!("nuff-pulse-hold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("inuse.1.hold");
        assert_eq!(hold_state(&path), Hold::Missing);
        std::fs::write(&path, b"").unwrap();
        assert_eq!(hold_state(&path), Hold::Free);
        let held = std::fs::File::open(&path).unwrap();
        assert_eq!(hold_state(&path), Hold::Held);
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
