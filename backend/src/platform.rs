//! Everything that differs between Unix and Windows lives here: the home directory, private
//! files, path comparison, executable detection and agent process-tree control.
//!
//! Process trees:
//! - Unix: each agent runs in its own process group; cancellation signals the group
//!   (SIGTERM, grace period, SIGKILL). Orphans from a crashed gateway are reaped on restart.
//! - Windows: each agent is assigned to a Job Object with `KILL_ON_JOB_CLOSE`, so the whole tree
//!   dies when the job is terminated *or* when the gateway exits for any reason. Cancellation
//!   first sends CTRL_BREAK to the agent's process group (when it shares our console), then
//!   terminates the job.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long an agent gets to exit after the polite stop request before it is killed.
const GRACE: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------------------------
// Home directory and private files

/// The user's home directory (`USERPROFILE` on Windows, `HOME` elsewhere).
pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    if let Some(p) = std::env::var_os(var).filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    #[allow(deprecated)]
    std::env::home_dir().unwrap_or_else(|| PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" }))
}

/// Create `dir` (and parents) readable only by the current user. On Windows the profile
/// directory's ACL already restricts access to the user, and new children inherit it.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Create (or truncate) a file readable only by the current user (mode 0600 on Unix; inherited
/// profile ACL on Windows).
pub fn create_private_file(path: &Path) -> io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

// ---------------------------------------------------------------------------------------------
// Paths

/// `std::fs::canonicalize`, but on Windows without the `\\?\` verbatim prefix whenever the plain
/// form means the same thing. Verbatim paths confuse Node-based CLIs when used as a cwd and
/// never match the `C:\…` paths agents report back.
pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(p).map(|c| simplify(&c))
}

#[cfg(windows)]
fn simplify(p: &Path) -> PathBuf {
    let Some(s) = p.to_str() else { return p.to_path_buf() };
    let plain = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        // Only `X:\…` drive paths; leave volume GUIDs and other verbatim forms alone.
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            rest.to_string()
        } else {
            return p.to_path_buf();
        }
    } else {
        return p.to_path_buf();
    };
    // Paths past MAX_PATH or with components Win32 would reinterpret need the verbatim form.
    const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    let risky = plain.len() >= 260
        || plain.split('\\').skip(1).any(|c| {
            let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
            c.ends_with('.') || c.ends_with(' ') || RESERVED.contains(&stem.as_str())
        });
    if risky { p.to_path_buf() } else { PathBuf::from(plain) }
}

#[cfg(not(windows))]
fn simplify(p: &Path) -> PathBuf {
    p.to_path_buf()
}

/// Component-wise key for comparing paths: case-insensitive on Windows (NTFS default).
fn path_key(p: &Path) -> Vec<String> {
    p.components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy();
            if cfg!(windows) { s.to_lowercase() } else { s.into_owned() }
        })
        .collect()
}

/// `path.starts_with(root)`, case-insensitive on Windows.
pub fn path_starts_with(path: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let (p, r) = (path_key(path), path_key(root));
        p.len() >= r.len() && p[..r.len()] == r[..]
    } else {
        path.starts_with(root)
    }
}

/// Path equality, case-insensitive on Windows.
pub fn path_eq(a: &Path, b: &Path) -> bool {
    if cfg!(windows) { path_key(a) == path_key(b) } else { a == b }
}

/// True when `name` names a file path rather than a bare command to look up on PATH.
pub fn is_explicit_path(name: &str) -> bool {
    name.contains('/') || (cfg!(windows) && (name.contains('\\') || Path::new(name).is_absolute()))
}

// ---------------------------------------------------------------------------------------------
// Executables

/// Extensions Windows will execute (from PATHEXT), lower-case without the dot.
#[cfg(windows)]
pub fn exe_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_default();
    let mut v: Vec<String> = raw
        .split(';')
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e != "js" && e != "vbs" && e != "wsf" && e != "jse" && e != "vbe" && e != "msc")
        .collect();
    if v.is_empty() {
        v = ["com", "exe", "bat", "cmd"].map(String::from).to_vec();
    }
    v
}

/// Candidate file names for a command: the name itself, plus `name.<ext>` for each PATHEXT
/// extension on Windows when the name has no extension of its own.
pub fn exe_candidates(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let has_ext = Path::new(name).extension().is_some_and(|e| {
            let e = e.to_string_lossy().to_ascii_lowercase();
            exe_extensions().contains(&e)
        });
        if !has_ext {
            return exe_extensions().into_iter().map(|e| format!("{name}.{e}")).collect();
        }
    }
    vec![name.to_string()]
}

pub fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(windows)]
    {
        p.is_file()
            && p.extension().is_some_and(|e| exe_extensions().contains(&e.to_string_lossy().to_ascii_lowercase()))
    }
}

/// True for Windows batch files, which `Command` can only run through `cmd.exe`.
pub fn is_batch(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// Fallback directories searched after PATH (gateways started by launchd/systemd/a tray app
/// often have a minimal PATH).
pub fn extra_bin_dirs() -> Vec<PathBuf> {
    let home = home_dir();
    if cfg!(windows) {
        let mut v = vec![home.join(".local").join("bin"), home.join(".claude").join("local")];
        if let Some(appdata) = std::env::var_os("APPDATA") {
            v.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            v.push(PathBuf::from(&local).join("Programs").join("nodejs"));
            v.push(PathBuf::from(local).join("Programs"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            v.push(PathBuf::from(pf).join("nodejs"));
        }
        v.push(home.join(".cargo").join("bin"));
        v
    } else {
        let mut v = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            home.join(".local/bin"),
            home.join(".claude/local"),
            home.join(".npm-global/bin"),
            home.join(".cargo/bin"),
        ];
        if cfg!(target_os = "linux") {
            // Homebrew on Linux and snap-installed Node, common on servers.
            v.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
            v.push(home.join(".linuxbrew/bin"));
            v.push(PathBuf::from("/snap/bin"));
        }
        v
    }
}

/// True when nobody can open a browser on this machine: an SSH session, or (on Linux) no
/// graphical display. CLI logins then need a URL/code flow that finishes on another device.
pub fn is_headless() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("SSH_CONNECTION") || set("SSH_TTY") {
        return true;
    }
    cfg!(target_os = "linux") && !set("DISPLAY") && !set("WAYLAND_DISPLAY")
}

/// Resolves when the gateway is asked to stop: Ctrl+C everywhere, plus SIGTERM on Unix (what
/// systemd, Docker and `kill` send), so a service stop still cancels running agents cleanly.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

// ---------------------------------------------------------------------------------------------
// Agent process trees

/// Prepare a command so the agent and everything it starts can be stopped as one unit.
pub fn configure(cmd: &mut tokio::process::Command) {
    #[cfg(unix)]
    {
        // Own process group so cancellation reaches any subprocesses the agent starts.
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        // A new process group lets us target CTRL_BREAK at the agent alone and keeps the user's
        // Ctrl+C in the gateway's terminal from hitting agents directly (shutdown cancels them).
        // Without a console of our own (e.g. started from a tray app), don't let every agent
        // pop up a console window.
        let mut flags = CREATE_NEW_PROCESS_GROUP;
        if !win::has_console() {
            flags |= CREATE_NO_WINDOW;
        }
        cmd.creation_flags(flags);
    }
}

/// Handle on a spawned agent's process tree. On Windows, dropping it kills whatever is left of
/// the tree (Job Object with `KILL_ON_JOB_CLOSE`), so keep it alive until the run is over.
pub struct ProcGuard {
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<win::Job>,
}

/// Call right after spawning.
pub fn attach(child: &tokio::process::Child) -> ProcGuard {
    #[cfg(windows)]
    {
        let job = win::Job::new();
        if let (Some(job), Some(h)) = (&job, child.raw_handle()) {
            if !job.assign(h) {
                tracing::warn!("could not assign agent to a job object; cancellation may leave subprocesses running");
            }
        }
        ProcGuard { pid: child.id(), job }
    }
    #[cfg(not(windows))]
    ProcGuard { pid: child.id() }
}

/// Politely stop the agent tree, wait up to the grace period, then kill it.
pub async fn terminate(child: &mut tokio::process::Child, guard: &ProcGuard) {
    #[cfg(unix)]
    {
        if let Some(pid) = guard.pid {
            // SAFETY: plain syscall; negative pid targets the process group created in `configure`.
            unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
        }
        if tokio::time::timeout(GRACE, child.wait()).await.is_err() {
            if let Some(pid) = guard.pid {
                unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
            }
            let _ = child.kill().await;
        }
    }
    #[cfg(windows)]
    {
        let asked = guard.pid.is_some_and(win::ctrl_break);
        if !asked || tokio::time::timeout(GRACE, child.wait()).await.is_err() {
            if let Some(job) = &guard.job {
                job.terminate();
            }
            let _ = child.kill().await;
        }
        // The agent may have exited on its own while children linger; finish the tree off.
        if let Some(job) = &guard.job {
            job.terminate();
        }
    }
}

/// Stop an agent tree left behind by a previous gateway run (identified by its root pid).
/// `sys` must have a fresh process table. Unix signals the process group; Windows kills the
/// process and its descendants (normally already gone thanks to `KILL_ON_JOB_CLOSE`).
pub fn kill_orphan_tree(sys: &sysinfo::System, pid: u32) {
    #[cfg(unix)]
    {
        let _ = sys;
        // SAFETY: plain syscall on the process group the previous run created.
        unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
    }
    #[cfg(not(unix))]
    {
        use sysinfo::Pid;
        use std::collections::HashMap;
        let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (p, proc_) in sys.processes() {
            if let Some(parent) = proc_.parent() {
                children.entry(parent).or_default().push(*p);
            }
        }
        // Kill leaves first so nothing respawns under a dying parent.
        let mut order = Vec::new();
        let mut stack = vec![Pid::from_u32(pid)];
        while let Some(p) = stack.pop() {
            if order.contains(&p) {
                continue;
            }
            order.push(p);
            if let Some(c) = children.get(&p) {
                stack.extend(c.iter().copied());
            }
        }
        for p in order.into_iter().rev() {
            if let Some(proc_) = sys.process(p) {
                proc_.kill();
            }
        }
    }
}

/// Human-readable reason an agent process ended unsuccessfully.
pub fn describe_exit(status: std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let (None, Some(sig)) = (status.code(), status.signal()) {
            return format!("Agent killed by signal {sig}");
        }
    }
    match status.code() {
        // STATUS_CONTROL_C_EXIT: the process ended because of Ctrl+C / Ctrl+Break.
        Some(c) if cfg!(windows) && c as u32 == 0xC000_013A => "Agent terminated (Ctrl+C/Break)".into(),
        Some(c) => format!("Agent exited with code {c}"),
        None => "Agent exited abnormally".into(),
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::io::RawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Console::{GenerateConsoleCtrlEvent, GetConsoleWindow, CTRL_BREAK_EVENT};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub fn has_console() -> bool {
        // SAFETY: no arguments; returns null when the process has no console.
        !unsafe { GetConsoleWindow() }.is_null()
    }

    /// Send CTRL_BREAK to the process group rooted at `pid`. Only works when the agent shares
    /// our console (i.e. it was not started with CREATE_NO_WINDOW).
    pub fn ctrl_break(pid: u32) -> bool {
        has_console() && unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) } != 0
    }

    pub struct Job(HANDLE);
    // SAFETY: a job handle is a kernel object reference usable from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub fn new() -> Option<Self> {
            // SAFETY: FFI with valid (null = default) arguments; the handle is owned by `Job`.
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
                }
                let job = Job(h);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                (ok != 0).then_some(job)
            }
        }

        pub fn assign(&self, process: RawHandle) -> bool {
            // SAFETY: both handles are valid for the duration of the call.
            unsafe { AssignProcessToJobObject(self.0, process as HANDLE) != 0 }
        }

        pub fn terminate(&self) {
            // SAFETY: valid job handle.
            unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: we own the handle. Closing the last handle kills remaining processes.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_paths() {
        assert!(is_explicit_path("./bin/claude"));
        assert!(is_explicit_path("/usr/local/bin/codex"));
        assert!(!is_explicit_path("claude"));
        if cfg!(windows) {
            assert!(is_explicit_path(r"C:\tools\claude.exe"));
            assert!(is_explicit_path(r"bin\claude"));
        }
    }

    #[test]
    fn path_prefix_rules() {
        let root = home_dir();
        assert!(path_starts_with(&root.join("proj"), &root));
        assert!(!path_starts_with(&root, &root.join("proj")));
        if cfg!(windows) {
            assert!(path_starts_with(Path::new(r"c:\users\me\proj"), Path::new(r"C:\Users\Me")));
            assert!(path_eq(Path::new(r"C:\A\b"), Path::new(r"c:\a\B")));
        } else {
            assert!(!path_eq(Path::new("/A/b"), Path::new("/a/b")));
        }
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_prefix_is_stripped() {
        assert_eq!(simplify(Path::new(r"\\?\C:\Users\me")), PathBuf::from(r"C:\Users\me"));
        assert_eq!(simplify(Path::new(r"\\?\UNC\srv\share\x")), PathBuf::from(r"\\srv\share\x"));
        assert_eq!(simplify(Path::new(r"\\?\C:\x\CON")), PathBuf::from(r"\\?\C:\x\CON"));
        let tmp = canonicalize(&std::env::temp_dir()).unwrap();
        assert!(!tmp.to_string_lossy().starts_with(r"\\?\"));
    }

    /// Cancellation must take down the agent *and* anything it started.
    #[tokio::test]
    async fn terminate_kills_the_whole_tree() {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let mut cmd = if cfg!(windows) {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/C", "start /B ping -n 60 127.0.0.1 >NUL & ping -n 60 127.0.0.1 >NUL"]);
            c
        } else {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", "sleep 60 & sleep 60"]);
            c
        };
        cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
        configure(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let guard = attach(&child);
        let root = Pid::from_u32(child.id().unwrap());

        // Wait until the agent has started its own children.
        let descendants = |sys: &System| -> Vec<Pid> {
            let mut out = vec![];
            let mut stack = vec![root];
            while let Some(p) = stack.pop() {
                for (pid, proc_) in sys.processes() {
                    if proc_.parent() == Some(p) && !out.contains(pid) {
                        out.push(*pid);
                        stack.push(*pid);
                    }
                }
            }
            out
        };
        let mut sys = System::new();
        let mut kids = vec![];
        for _ in 0..50 {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
            kids = descendants(&sys);
            if kids.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(kids.len() >= 2, "test agent did not start its subprocesses");

        terminate(&mut child, &guard).await;
        let status = tokio::time::timeout(Duration::from_secs(1), child.wait()).await.expect("agent reaped").unwrap();
        assert!(!status.success());
        // Grandchildren may need a moment to be reaped by init / the kernel.
        for _ in 0..30 {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
            if kids.iter().all(|k| sys.process(*k).is_none_or(|p| matches!(p.status(), sysinfo::ProcessStatus::Zombie))) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("subprocesses survived cancellation: {kids:?}");
    }

    #[test]
    fn private_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ac-plat-{}", std::process::id()));
        create_private_dir(&dir).unwrap();
        let path = dir.join("secret");
        use std::io::Write;
        writeln!(create_private_file(&path).unwrap(), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
