//! The real Launcher: a new kitty OS window, or the clipboard outside kitty.
//!
//! In kitty (`KITTY_WINDOW_ID` is set and `kitty` is on PATH) den starts a new
//! kitty process with `--detach`, so no remote control is needed. Outside kitty
//! the command goes to the clipboard: `wl-copy` on Wayland, else `xclip` or
//! `xsel` on X11. Every call has a timeout. What runs is decided by the pure
//! functions here ([`window_mode`], [`clipboard_invocation`], and
//! [`crate::handoff::command::kitty_invocation`]), which the tests check.

use crate::{
    handoff::{
        WindowCommand, WindowMode,
        command::{self, CLAUDE_PROGRAM, KITTY_PROGRAM},
    },
    ports::{KittyWindow, LaunchError, Launcher, TerminalControl},
    process::{self, Invocation, Output},
};
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

/// The most opening a kitty window may take, in seconds (kitty returns as soon
/// as it has detached).
pub const KITTY_TIMEOUT_SECS: u64 = 15;
/// The most a clipboard tool may take to take the text, in seconds.
pub const CLIPBOARD_TIMEOUT_SECS: u64 = 5;
/// The most a read/close Kitty remote-control RPC may take, in seconds.
pub const KITTY_RPC_TIMEOUT_SECS: u64 = 4;
/// The most a focus/send-text Kitty remote-control RPC may take, in seconds.
pub const KITTY_ACTION_TIMEOUT_SECS: u64 = 5;
/// Delay between bracketed paste and submitting carriage return, in milliseconds.
pub const KITTY_SUBMIT_DELAY_MS: u64 = 300;
const WL_COPY: &str = "wl-copy";
const XCLIP: &str = "xclip";
const XSEL: &str = "xsel";

/// What den knows about where it runs, from its environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEnvironment {
    /// kitty sets `KITTY_WINDOW_ID` in the programs it runs.
    pub in_kitty: bool,
    /// `KITTY_LISTEN_ON`, when set and non-blank, so launched windows join the
    /// controlled Kitty instance instead of detaching into a separate one.
    pub kitty_listen_on: Option<String>,
    /// `WAYLAND_DISPLAY` is set.
    pub wayland: bool,
    /// `DISPLAY` is set.
    pub x11: bool,
    /// The folders of `PATH`, in order.
    pub path: Vec<PathBuf>,
}

impl LaunchEnvironment {
    /// From environment variables (`std::env::var_os` in production).
    pub fn from_env(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let set = |name: &str| lookup(name).is_some_and(|v| !v.is_empty());
        let kitty_listen_on = lookup("KITTY_LISTEN_ON")
            .and_then(|v| v.into_string().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Self {
            in_kitty: set("KITTY_WINDOW_ID"),
            kitty_listen_on,
            wayland: set("WAYLAND_DISPLAY"),
            x11: set("DISPLAY"),
            path: lookup("PATH")
                .map(|p| std::env::split_paths(&p).collect())
                .unwrap_or_default(),
        }
    }

    /// Where `program` is on PATH, if it is an executable file there.
    pub fn find(&self, program: &str) -> Option<PathBuf> {
        self.path
            .iter()
            .map(|dir| dir.join(program))
            .find(|candidate| is_executable(candidate))
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    /// Any execute bit.
    const EXECUTE_BITS: u32 = 0o111;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & EXECUTE_BITS != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// A window opens when den runs inside kitty and kitty is on PATH; otherwise
/// the clipboard is used, and the sheet says why.
pub fn window_mode(environment: &LaunchEnvironment, kitty_found: bool) -> WindowMode {
    match (environment.in_kitty, kitty_found) {
        (true, true) => WindowMode::Kitty,
        (true, false) => WindowMode::Clipboard {
            why: "den runs in kitty but `kitty` is not on PATH".to_owned(),
        },
        (false, _) => WindowMode::Clipboard {
            why: "den is not running in kitty".to_owned(),
        },
    }
}

/// The clipboard tool to run (the text goes to its stdin): `wl-copy` on
/// Wayland, else `xclip`, else `xsel` on X11; an error naming what to install
/// when there is none.
pub fn clipboard_invocation(
    environment: &LaunchEnvironment,
    available: impl Fn(&str) -> bool,
) -> Result<Invocation, String> {
    if environment.wayland && available(WL_COPY) {
        return Ok(Invocation::new(WL_COPY).discard_output());
    }
    if environment.x11 && available(XCLIP) {
        return Ok(Invocation::new(XCLIP)
            .args(["-selection", "clipboard"])
            .discard_output());
    }
    if environment.x11 && available(XSEL) {
        return Ok(Invocation::new(XSEL)
            .args(["--clipboard", "--input"])
            .discard_output());
    }
    Err(match (environment.wayland, environment.x11) {
        (true, _) => "no clipboard tool: install wl-clipboard (wl-copy)".to_owned(),
        (false, true) => "no clipboard tool: install xclip or xsel".to_owned(),
        (false, false) => {
            "no graphical session to copy to (neither WAYLAND_DISPLAY nor DISPLAY is set)"
                .to_owned()
        }
    })
}

/// The kitty invocation [`KittyLauncher::open_window`] executes: remote launch
/// into the controlled Kitty instance when `KITTY_LISTEN_ON` is set, otherwise
/// a detached OS window via [`command::kitty_invocation`].
pub fn kitty_open_invocation(
    environment: &LaunchEnvironment,
    window: &WindowCommand,
) -> Invocation {
    let mut invocation = match environment.kitty_listen_on.as_deref() {
        Some(socket) => command::kitty_remote_launch_invocation(socket, window),
        None => command::kitty_invocation(window),
    };
    if let Some(kitty_program) = environment.find(KITTY_PROGRAM) {
        invocation.program = kitty_program.into_os_string();
    }
    invocation
}

/// The kitty-or-clipboard adapter.
#[derive(Debug, Clone)]
pub struct KittyLauncher {
    environment: LaunchEnvironment,
}

impl KittyLauncher {
    pub fn new(environment: LaunchEnvironment) -> Self {
        Self { environment }
    }
}

impl Launcher for KittyLauncher {
    fn window_mode(&self) -> WindowMode {
        window_mode(
            &self.environment,
            self.environment.find(KITTY_PROGRAM).is_some(),
        )
    }

    fn claude_available(&self) -> bool {
        self.environment.find(CLAUDE_PROGRAM).is_some()
    }

    fn open_window(&self, window: &WindowCommand) -> Result<(), LaunchError> {
        let invocation = kitty_open_invocation(&self.environment, window);
        let error = |detail: String| LaunchError {
            operation: format!("open a kitty window in {}", window.directory.display()),
            detail,
        };
        let output =
            process::run_invocation(&invocation, &[], Duration::from_secs(KITTY_TIMEOUT_SECS))
                .map_err(|e| error(e.to_string()))?;
        if output.output_left_open {
            tracing::warn!("kitty's detached window kept den's output pipes open");
        }
        if output.status.success() {
            Ok(())
        } else {
            let stderr = output.stderr_text();
            Err(error(if stderr.is_empty() {
                format!("kitty exited with {}", output.status)
            } else {
                stderr
            }))
        }
    }

    fn copy_to_clipboard(&self, text: &str) -> Result<(), LaunchError> {
        let error = |detail: String| LaunchError {
            operation: "copy the command to the clipboard".to_owned(),
            detail,
        };
        let invocation =
            clipboard_invocation(&self.environment, |p| self.environment.find(p).is_some())
                .map_err(error)?;
        let output = process::run_invocation(
            &invocation,
            text.as_bytes(),
            Duration::from_secs(CLIPBOARD_TIMEOUT_SECS),
        )
        .map_err(|e| error(e.to_string()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(error(format!(
                "{} exited with {}",
                invocation.program_name(),
                output.status
            )))
        }
    }
}

/// One Kitty window parsed from `kitty @ ls`, including process metadata for
/// fail-closed self-window resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KittyLsWindow {
    pub window: KittyWindow,
    pub pid: u32,
    pub foreground_pids: Vec<u32>,
    pub is_self: bool,
    pub den_home: bool,
}

/// Parses the JSON tree returned by `kitty @ ls` with process ownership metadata.
pub fn parse_ls_entries(raw: &str) -> Result<Vec<KittyLsWindow>, LaunchError> {
    let error = |detail: String| LaunchError {
        operation: "parse kitty window list".to_owned(),
        detail,
    };
    let os_windows: Value =
        serde_json::from_str(raw).map_err(|e| error(format!("invalid kitty @ ls JSON: {e}")))?;
    let Some(os_arr) = os_windows.as_array() else {
        return Err(error("kitty @ ls did not return a JSON array".to_owned()));
    };

    let mut out = Vec::new();
    for os_win in os_arr {
        let Some(tabs) = os_win.get("tabs").and_then(Value::as_array) else {
            continue;
        };
        for tab in tabs {
            let Some(windows) = tab.get("windows").and_then(Value::as_array) else {
                continue;
            };
            for win in windows {
                let Some(id) = win.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let pid = win
                    .get("pid")
                    .and_then(Value::as_u64)
                    .and_then(|p| u32::try_from(p).ok())
                    .unwrap_or(0);
                let cwd = win
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
                let title = win
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let is_focused = win
                    .get("is_focused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let is_self = win.get("is_self").and_then(Value::as_bool).unwrap_or(false);
                let den_home = win
                    .get("user_vars")
                    .and_then(Value::as_object)
                    .and_then(|vars| vars.get("den_home"))
                    .and_then(Value::as_str)
                    .is_some_and(|v| v == "1");

                let mut foreground_pids = Vec::new();
                let mut foreground_cmdlines = Vec::new();
                if let Some(procs) = win.get("foreground_processes").and_then(Value::as_array) {
                    for proc in procs {
                        if let Some(proc_pid) = proc
                            .get("pid")
                            .and_then(Value::as_u64)
                            .and_then(|p| u32::try_from(p).ok())
                            .filter(|p| *p > 0)
                        {
                            foreground_pids.push(proc_pid);
                        }
                        let cmdline: Vec<String> = proc
                            .get("cmdline")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !cmdline.is_empty() {
                            foreground_cmdlines.push(cmdline);
                        }
                    }
                }

                out.push(KittyLsWindow {
                    window: KittyWindow {
                        id,
                        title,
                        is_focused,
                        cwd,
                        foreground_cmdlines,
                    },
                    pid,
                    foreground_pids,
                    is_self,
                    den_home,
                });
            }
        }
    }

    Ok(out)
}

/// Parses the JSON tree returned by `kitty @ ls` into [`KittyWindow`] values.
pub fn parse_ls_json(raw: &str) -> Result<Vec<KittyWindow>, LaunchError> {
    parse_ls_entries(raw).map(|entries| entries.into_iter().map(|e| e.window).collect())
}

/// Locates `den`'s own Kitty window, verifying PID ownership when resolving
/// `KITTY_WINDOW_ID` so stale env vars (e.g. tmux reattach or Kitty restart ID
/// reuse) cannot point at an unrelated window. Preserves `is_self` and
/// `den_home` fallbacks when Kitty does not expose a PID match for `self_pid`.
pub fn find_self_window_for_pid(
    windows: &[KittyLsWindow],
    env_win_id: Option<u64>,
    self_pid: u32,
) -> Option<&KittyLsWindow> {
    let hosts_self = |w: &KittyLsWindow| {
        self_pid > 0 && (w.pid == self_pid || w.foreground_pids.contains(&self_pid))
    };
    if let Some(id) = env_win_id
        && let Some(w) = windows.iter().find(|w| w.window.id == id && hosts_self(w))
    {
        return Some(w);
    }
    windows
        .iter()
        .find(|w| hosts_self(w))
        .or_else(|| windows.iter().find(|w| w.is_self))
        .or_else(|| windows.iter().find(|w| w.den_home))
}
/// Validates that `win_id` is a numeric Kitty window id.
pub fn parse_window_id(win_id: &str, operation: &str) -> Result<u64, LaunchError> {
    win_id.trim().parse::<u64>().map_err(|_| LaunchError {
        operation: operation.to_owned(),
        detail: format!("invalid kitty window id: '{win_id}'"),
    })
}

/// Verifies that `win_id` is numeric and present in `windows`.
pub fn ensure_window_exists_in(
    windows: &[KittyWindow],
    win_id: &str,
    operation: &str,
) -> Result<u64, LaunchError> {
    let win_num = parse_window_id(win_id, operation)?;
    if windows.iter().any(|w| w.id == win_num) {
        Ok(win_num)
    } else {
        Err(LaunchError {
            operation: operation.to_owned(),
            detail: format!("kitty window {win_id} is no longer open"),
        })
    }
}

/// Extracts the Claude Code session name from a foreground command line when
/// the executable is `claude` and the session is passed via `-n <session>`,
/// `--resume <session>`, `-n=<session>`, or `--resume=<session>`.
fn cmdline_claude_session(argv: &[String]) -> Option<&str> {
    let is_claude = argv
        .first()
        .and_then(|program| Path::new(program).file_name())
        .is_some_and(|name| name == CLAUDE_PROGRAM);
    if !is_claude {
        return None;
    }
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        if arg == "-n" || arg == "--resume" {
            return args.next().map(String::as_str);
        }
        if let Some(value) = arg
            .strip_prefix("-n=")
            .or_else(|| arg.strip_prefix("--resume="))
        {
            return Some(value);
        }
        if matches!(
            arg.as_str(),
            "--permission-mode" | "--setting-sources" | "--append-system-prompt"
        ) {
            let _ = args.next();
        }
    }
    None
}

pub fn window_matches_session(window: &KittyWindow, session: &str) -> bool {
    !session.is_empty()
        && window
            .foreground_cmdlines
            .iter()
            .any(|argv| cmdline_claude_session(argv) == Some(session))
}

/// Checks that the foreground identity observed before pasting is still present
/// before submitting `\r`, so a Job exiting to a shell during `submit_delay`
/// never receives a bare carriage return.
fn foreground_identity_preserved(before: &KittyWindow, after: &KittyWindow) -> bool {
    let before_sessions: Vec<&str> = before
        .foreground_cmdlines
        .iter()
        .filter_map(|argv| cmdline_claude_session(argv))
        .collect();
    if !before_sessions.is_empty() {
        before_sessions
            .iter()
            .all(|session| window_matches_session(after, session))
    } else {
        after.foreground_cmdlines == before.foreground_cmdlines
    }
}

/// Finds the Kitty window matching a Job for focusing: prefers a Claude
/// foreground process naming `session` in `worktree`, then one naming
/// `session` with absent `cwd`, never matches a window whose `cwd` is a
/// different path, and falls back to a `cwd == worktree` window only when no
/// window matches the session.
pub fn find_job_window<'a>(
    windows: &'a [KittyWindow],
    session: &str,
    worktree: &Path,
) -> Option<&'a KittyWindow> {
    find_job_window_for_steer(windows, session, worktree)
        .or_else(|| {
            windows
                .iter()
                .find(|w| window_matches_session(w, session) && w.cwd.is_none())
        })
        .or_else(|| windows.iter().find(|w| w.cwd.as_deref() == Some(worktree)))
}

/// Finds the Kitty window matching a Job for steering (`send-text`): requires
/// both a verified Claude session match and a matching `worktree` `cwd`, so
/// same-named sessions across owners cannot steer the wrong window when `cwd`
/// metadata is absent, and never falls back to an unrelated shell matched only
/// by `cwd`.
pub fn find_job_window_for_steer<'a>(
    windows: &'a [KittyWindow],
    session: &str,
    worktree: &Path,
) -> Option<&'a KittyWindow> {
    windows
        .iter()
        .find(|w| window_matches_session(w, session) && w.cwd.as_deref() == Some(worktree))
}

/// Why [`KittyControl::try_from_lookup`] could not build a controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KittyControlUnavailable {
    /// `KITTY_LISTEN_ON` is unset or blank.
    ListenOnUnset,
    /// `KITTY_LISTEN_ON` is set, but `kitty` is not on `PATH`.
    KittyNotOnPath,
}

impl KittyControlUnavailable {
    pub fn message(self) -> &'static str {
        match self {
            Self::ListenOnUnset => "Kitty remote control is unavailable (KITTY_LISTEN_ON is unset)",
            Self::KittyNotOnPath => "Kitty remote control is unavailable (`kitty` is not on PATH)",
        }
    }
}

/// Diagnoses why Kitty remote control is unavailable, distinguishing an unset
/// `KITTY_LISTEN_ON` from `kitty` missing from `PATH`.
pub fn kitty_unavailable_notice_with(
    window_mode: &WindowMode,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> String {
    if let WindowMode::Clipboard { why } = window_mode
        && why.contains("not on PATH")
    {
        return KittyControlUnavailable::KittyNotOnPath.message().to_owned();
    }
    match KittyControl::try_from_lookup(lookup, 0) {
        Err(reason) => reason.message().to_owned(),
        Ok(_) => {
            "Kitty remote control is unavailable (KITTY_LISTEN_ON is unset or `kitty` is not on PATH)"
                .to_owned()
        }
    }
}

/// Kitty remote-control adapter backed by `kitty @ --to <socket>`.
///
/// Fails closed when `KITTY_LISTEN_ON` is unset or `kitty` is absent from PATH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KittyControl {
    socket: String,
    self_pid: u32,
    kitty_program: PathBuf,
    env_window_id: Option<u64>,
    submit_delay: Duration,
}

impl KittyControl {
    /// Constructs a controller from the current process environment.
    /// Returns `None` unless `KITTY_LISTEN_ON` is non-empty and `kitty` is on PATH.
    pub fn from_env() -> Option<Self> {
        Self::try_from_env().ok()
    }

    /// Like [`Self::from_env`], returning why remote control is unavailable.
    pub fn try_from_env() -> Result<Self, KittyControlUnavailable> {
        Self::try_from_lookup(|name| std::env::var_os(name), std::process::id())
    }

    /// Constructs a controller from a caller-provided environment lookup.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>, self_pid: u32) -> Option<Self> {
        Self::try_from_lookup(lookup, self_pid).ok()
    }

    /// Like [`Self::from_lookup`], returning why remote control is unavailable.
    pub fn try_from_lookup(
        lookup: impl Fn(&str) -> Option<OsString>,
        self_pid: u32,
    ) -> Result<Self, KittyControlUnavailable> {
        let Some(socket) = lookup("KITTY_LISTEN_ON")
            .and_then(|v| v.into_string().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        else {
            return Err(KittyControlUnavailable::ListenOnUnset);
        };
        let Some(kitty_program) = LaunchEnvironment::from_env(&lookup).find(KITTY_PROGRAM) else {
            return Err(KittyControlUnavailable::KittyNotOnPath);
        };
        let env_window_id = lookup("KITTY_WINDOW_ID")
            .and_then(|v| v.into_string().ok())
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        Ok(Self {
            socket,
            self_pid,
            kitty_program,
            env_window_id,
            submit_delay: Duration::from_millis(KITTY_SUBMIT_DELAY_MS),
        })
    }
    /// Overrides the delay between bracketed paste and submitting `\r`.
    #[must_use]
    pub fn with_submit_delay(mut self, delay: Duration) -> Self {
        self.submit_delay = delay;
        self
    }

    pub fn socket(&self) -> &str {
        &self.socket
    }

    pub fn self_pid(&self) -> u32 {
        self.self_pid
    }

    fn run_kitty(
        &self,
        operation: &str,
        args: &[&str],
        stdin: &[u8],
        timeout: Duration,
    ) -> Result<Output, LaunchError> {
        let invocation = Invocation::new(&self.kitty_program)
            .args(["@", "--to", self.socket.as_str()])
            .args(args.iter().copied());
        let error = |detail: String| LaunchError {
            operation: operation.to_owned(),
            detail,
        };
        let output = process::run_invocation(&invocation, stdin, timeout)
            .map_err(|e| error(e.to_string()))?;
        if output.status.success() {
            Ok(output)
        } else {
            let stderr = output.stderr_text();
            Err(error(if stderr.is_empty() {
                format!("kitty exited with {}", output.status)
            } else {
                stderr
            }))
        }
    }

    fn list_ls_entries(&self) -> Result<Vec<KittyLsWindow>, LaunchError> {
        let output = self.run_kitty(
            "list kitty windows",
            &["ls"],
            &[],
            Duration::from_secs(KITTY_RPC_TIMEOUT_SECS),
        )?;
        parse_ls_entries(&output.stdout_text())
    }

    /// Verifies `win_id` is currently open in this Kitty instance, and when
    /// `forbid_self` is set, refuses to target `den`'s own window or any window
    /// when PID metadata cannot confirm which window hosts `den`.
    fn ensure_window_exists_entry(
        &self,
        win_id: &str,
        operation: &str,
        forbid_self: bool,
    ) -> Result<KittyLsWindow, LaunchError> {
        let win_num = parse_window_id(win_id, operation)?;
        let entries = self.list_ls_entries().map_err(|e| LaunchError {
            operation: operation.to_owned(),
            detail: format!(
                "could not verify kitty window {win_id} exists: {}",
                e.detail
            ),
        })?;
        let Some(target) = entries.iter().find(|e| e.window.id == win_num) else {
            return Err(LaunchError {
                operation: operation.to_owned(),
                detail: format!("kitty window {win_id} is no longer open"),
            });
        };
        if forbid_self {
            let pid_self = (self.self_pid > 0)
                .then(|| {
                    entries.iter().find(|w| {
                        w.pid == self.self_pid || w.foreground_pids.contains(&self.self_pid)
                    })
                })
                .flatten();
            let resolved_self =
                find_self_window_for_pid(&entries, self.env_window_id, self.self_pid);
            // Fail closed whenever PID metadata cannot confirm which window is
            // den's own window (ADR-0013: never infer safety from stale
            // `den_home` or `is_self` markers without a PID match).
            let target_is_self = pid_self.is_some_and(|w| w.window.id == win_num)
                || (pid_self.is_none()
                    && (resolved_self.is_some_and(|w| w.window.id == win_num)
                        || target.is_self
                        || target.den_home
                        || self.env_window_id == Some(win_num)));
            if target_is_self {
                return Err(LaunchError {
                    operation: operation.to_owned(),
                    detail: format!("refusing to target den's own kitty window {win_num}"),
                });
            }
            if (self.self_pid > 0 && pid_self.is_none())
                || (self.env_window_id.is_some() && resolved_self.is_none())
            {
                return Err(LaunchError {
                    operation: operation.to_owned(),
                    detail: format!(
                        "refusing to target kitty window {win_num}: could not rule out den's own window"
                    ),
                });
            }
        }
        Ok(target.clone())
    }

    fn ensure_window_exists(
        &self,
        win_id: &str,
        operation: &str,
        forbid_self: bool,
    ) -> Result<u64, LaunchError> {
        self.ensure_window_exists_entry(win_id, operation, forbid_self)
            .map(|entry| entry.window.id)
    }

    fn send_submit_cr(&self, win_num: u64, operation: &str) -> Result<(), LaunchError> {
        let matcher = format!("id:{win_num}");
        self.run_kitty(
            operation,
            &["send-text", "--match", &matcher, "--stdin"],
            b"\r",
            Duration::from_secs(KITTY_ACTION_TIMEOUT_SECS),
        )?;
        Ok(())
    }

    /// Submits already-pasted input in `win_id` by sending a carriage return
    /// after verifying the window still exists, is not `den`'s own window, and
    /// is still running `expected_session`. Used as a safe recovery action when
    /// paste succeeded without submit.
    pub fn submit_window(&self, win_id: &str, expected_session: &str) -> Result<(), LaunchError> {
        let operation = format!("submit text in kitty window {win_id}");
        let entry = self.ensure_window_exists_entry(win_id, &operation, true)?;
        let win_num = entry.window.id;
        if !window_matches_session(&entry.window, expected_session) {
            return Err(LaunchError {
                operation,
                detail: format!(
                    "kitty window {win_num} is no longer running Claude session {expected_session}"
                ),
            });
        }
        self.send_submit_cr(win_num, &operation)
    }

    /// Sends `text` via bracketed paste after verifying the window still runs
    /// `expected_session`, waits `submit_delay`, re-verifies the target window
    /// still runs `expected_session` with the same foreground identity, then
    /// submits `\r`. Reports distinctly when pre-paste verification fails
    /// (nothing pasted), when pre-submit verification fails (definitely not
    /// submitted), vs when the submit RPC itself fails (submit result is
    /// unknown) so callers never blindly double-paste.
    pub fn send_text_bracketed(
        &self,
        win_id: &str,
        expected_session: &str,
        text: &str,
        submit_delay: Duration,
    ) -> Result<(), LaunchError> {
        let operation = format!("send text to kitty window {win_id}");
        let before = self.ensure_window_exists_entry(win_id, &operation, true)?;
        let win_num = before.window.id;
        if !window_matches_session(&before.window, expected_session) {
            return Err(LaunchError {
                operation,
                detail: format!(
                    "kitty window {win_num} is no longer running Claude session {expected_session}"
                ),
            });
        }
        let matcher = format!("id:{win_num}");
        // Kitty's `--bracketed-paste` takes choices `disable|auto|enable`
        // (bare flag exits 1); `=` binds the value so it cannot be mistaken
        // for positional text.
        self.run_kitty(
            &operation,
            &[
                "send-text",
                "--match",
                &matcher,
                "--bracketed-paste=enable",
                "--stdin",
            ],
            text.as_bytes(),
            Duration::from_secs(KITTY_ACTION_TIMEOUT_SECS),
        )?;
        if !submit_delay.is_zero() {
            std::thread::sleep(submit_delay);
        }
        let submit_op = format!("submit text in kitty window {win_id}");
        let after = match self.ensure_window_exists_entry(win_id, &submit_op, true) {
            Ok(after) => after,
            Err(err) => {
                return Err(LaunchError {
                    operation,
                    detail: format!(
                        "text was delivered but not submitted ({}): focus window {win_num} to inspect or press Enter rather than resending",
                        err.detail
                    ),
                });
            }
        };
        if !window_matches_session(&after.window, expected_session)
            || !foreground_identity_preserved(&before.window, &after.window)
        {
            return Err(LaunchError {
                operation,
                detail: format!(
                    "text was delivered but not submitted (foreground process in kitty window {win_num} changed): inspect window {win_num} before pressing Enter"
                ),
            });
        }
        if let Err(err) = self.send_submit_cr(win_num, &submit_op) {
            return Err(LaunchError {
                operation,
                detail: format!(
                    "text was delivered; submit result is unknown ({}): inspect window {win_num} before pressing Enter",
                    err.detail
                ),
            });
        }
        Ok(())
    }
}

impl TerminalControl for KittyControl {
    fn list_windows(&self) -> Result<Vec<KittyWindow>, LaunchError> {
        self.list_ls_entries()
            .map(|entries| entries.into_iter().map(|e| e.window).collect())
    }

    fn focus_window(&self, win_id: &str) -> Result<(), LaunchError> {
        let operation = format!("focus kitty window {win_id}");
        let win_num = self.ensure_window_exists(win_id, &operation, false)?;
        let matcher = format!("id:{win_num}");
        self.run_kitty(
            &operation,
            &["focus-window", "--match", &matcher],
            &[],
            Duration::from_secs(KITTY_ACTION_TIMEOUT_SECS),
        )?;
        Ok(())
    }

    fn get_window_text(&self, win_id: &str) -> Result<String, LaunchError> {
        let operation = format!("read kitty window {win_id}");
        let win_num = self.ensure_window_exists(win_id, &operation, false)?;
        let matcher = format!("id:{win_num}");
        let output = self.run_kitty(
            &operation,
            &["get-text", "--match", &matcher, "--extent", "screen"],
            &[],
            Duration::from_secs(KITTY_RPC_TIMEOUT_SECS),
        )?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn send_text(
        &self,
        win_id: &str,
        expected_session: &str,
        text: &str,
    ) -> Result<(), LaunchError> {
        self.send_text_bracketed(win_id, expected_session, text, self.submit_delay)
    }

    fn close_window(&self, win_id: &str) -> Result<(), LaunchError> {
        let operation = format!("close kitty window {win_id}");
        let win_num = self.ensure_window_exists(win_id, &operation, true)?;
        let matcher = format!("id:{win_num}");
        self.run_kitty(
            &operation,
            &["close-window", "--match", &matcher],
            &[],
            Duration::from_secs(KITTY_RPC_TIMEOUT_SECS),
        )?;
        Ok(())
    }
}
