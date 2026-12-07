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
        Self {
            in_kitty: set("KITTY_WINDOW_ID"),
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
        let invocation = command::kitty_invocation(window);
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
                let is_self = win
                    .get("is_self")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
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
/// reuse) cannot point at an unrelated window.
pub fn find_self_window_for_pid(
    windows: &[KittyLsWindow],
    env_win_id: Option<u64>,
    self_pid: u32,
) -> Option<&KittyLsWindow> {
    let hosts_self =
        |w: &KittyLsWindow| self_pid > 0 && (w.pid == self_pid || w.foreground_pids.contains(&self_pid));
    if let Some(id) = env_win_id
        && let Some(w) = windows.iter().find(|w| w.window.id == id)
    {
        if hosts_self(w) {
            return Some(w);
        }
        // Env var points at a live window that does not host `den`. Fail closed
        // unless another window actually hosts `self_pid`.
        return windows.iter().find(|w| hosts_self(w));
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

/// Finds the Kitty window matching a Job by `cwd == worktree`, falling back to
/// a foreground command line naming `session`.
pub fn find_job_window<'a>(
    windows: &'a [KittyWindow],
    session: &str,
    worktree: &Path,
) -> Option<&'a KittyWindow> {
    windows
        .iter()
        .find(|w| w.cwd.as_deref() == Some(worktree))
        .or_else(|| {
            if session.is_empty() {
                return None;
            }
            windows.iter().find(|w| {
                w.foreground_cmdlines
                    .iter()
                    .any(|args| args.iter().any(|arg| arg == session))
            })
        })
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
        Self::from_lookup(|name| std::env::var_os(name), std::process::id())
    }

    /// Constructs a controller from a caller-provided environment lookup.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>, self_pid: u32) -> Option<Self> {
        let socket = lookup("KITTY_LISTEN_ON")
            .and_then(|v| v.into_string().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())?;
        let kitty_program = LaunchEnvironment::from_env(&lookup).find(KITTY_PROGRAM)?;
        let env_window_id = lookup("KITTY_WINDOW_ID")
            .and_then(|v| v.into_string().ok())
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        Some(Self {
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
        let output =
            process::run_invocation(&invocation, stdin, timeout).map_err(|e| error(e.to_string()))?;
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
    /// `forbid_self` is set, refuses to target `den`'s own window.
    fn ensure_window_exists(
        &self,
        win_id: &str,
        operation: &str,
        forbid_self: bool,
    ) -> Result<u64, LaunchError> {
        let win_num = parse_window_id(win_id, operation)?;
        let entries = self.list_ls_entries().map_err(|e| LaunchError {
            operation: operation.to_owned(),
            detail: format!("could not verify kitty window {win_id} exists: {}", e.detail),
        })?;
        if !entries.iter().any(|e| e.window.id == win_num) {
            return Err(LaunchError {
                operation: operation.to_owned(),
                detail: format!("kitty window {win_id} is no longer open"),
            });
        }
        if forbid_self
            && find_self_window_for_pid(&entries, self.env_window_id, self.self_pid)
                .is_some_and(|w| w.window.id == win_num)
        {
            return Err(LaunchError {
                operation: operation.to_owned(),
                detail: format!("refusing to target den's own kitty window {win_num}"),
            });
        }
        Ok(win_num)
    }

    /// Sends `text` via bracketed paste, waits `submit_delay`, re-verifies the
    /// target window exists, then submits `\r`.
    pub fn send_text_bracketed(
        &self,
        win_id: &str,
        text: &str,
        submit_delay: Duration,
    ) -> Result<(), LaunchError> {
        let operation = format!("send text to kitty window {win_id}");
        let win_num = self.ensure_window_exists(win_id, &operation, true)?;
        let matcher = format!("id:{win_num}");
        self.run_kitty(
            &operation,
            &[
                "send-text",
                "--match",
                &matcher,
                "--bracketed-paste",
                "enable",
                "--stdin",
            ],
            text.as_bytes(),
            Duration::from_secs(KITTY_ACTION_TIMEOUT_SECS),
        )?;
        if !submit_delay.is_zero() {
            std::thread::sleep(submit_delay);
        }
        self.ensure_window_exists(win_id, &operation, true)?;
        self.run_kitty(
            &operation,
            &["send-text", "--match", &matcher, "--stdin"],
            b"\r",
            Duration::from_secs(KITTY_ACTION_TIMEOUT_SECS),
        )?;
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

    fn send_text(&self, win_id: &str, text: &str) -> Result<(), LaunchError> {
        self.send_text_bracketed(win_id, text, self.submit_delay)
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
