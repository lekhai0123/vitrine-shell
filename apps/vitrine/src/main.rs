#![windows_subsystem = "windows"]
//! Supervisor: starts the components, restarts crashed ones, falls back to safe mode and provides the
//! emergency hotkey. Stopping it stops the dock, whose
//! guard returns the native taskbar if it was hidden.
//! vitrine [--safe] [--quit] [--no-dock] [--no-menu-bar] [--no-search]
mod update;
mod winkey;

use platform_windows::Handle;
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Crash bookkeeping of one component. Pure so the policy can be tested.
#[derive(Default)]
pub struct Policy {
    crashes: Vec<Instant>,
    pub safe: bool,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Verdict {
    Restart,
    RestartSafe,
    GiveUp,
}

const WINDOW: Duration = Duration::from_secs(60);

impl Policy {
    /// Three crashes within a minute switch to safe mode; three more give up.
    pub fn crashed(&mut self, now: Instant) -> Verdict {
        self.crashes.retain(|t| now.duration_since(*t) < WINDOW);
        self.crashes.push(now);
        if self.crashes.len() < 3 {
            return if self.safe { Verdict::RestartSafe } else { Verdict::Restart };
        }
        self.crashes.clear();
        if self.safe {
            return Verdict::GiveUp;
        }
        self.safe = true;
        Verdict::RestartSafe
    }
}

/// Set when the supervisor ends; background duties stop on it.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Part {
    exe: &'static str,
    args: &'static [&'static str],
    child: Option<Child>,
    policy: Policy,
}

impl Part {
    fn start(&mut self, safe: bool) {
        let Ok(me) = std::env::current_exe() else { return };
        let mut c = Command::new(me.with_file_name(self.exe));
        c.args(self.args);
        if safe || self.policy.safe {
            c.arg("--safe");
        }
        self.child = match c.spawn() {
            Ok(c) => Some(c),
            Err(e) => {
                platform_windows::log::write(&format!("{} could not start: {e}", self.exe));
                None
            }
        };
    }
}

fn stop_all(parts: &mut [Part]) {
    for p in parts.iter() {
        ui::appearance::launch(p.exe, &["--quit"]);
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) && parts.iter_mut().any(alive) {
        std::thread::sleep(Duration::from_millis(30));
    }
    for p in parts.iter_mut() {
        if alive(p)
            && let Some(c) = &mut p.child
        {
            // Last resort for a hung component; it holds no state that needs saving.
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn alive(p: &mut Part) -> bool {
    p.child.as_mut().is_some_and(|c| c.try_wait().is_ok_and(|s| s.is_none()))
}

fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let has = |k: &str| args.iter().any(|a| a == k);
    // SAFETY: handles live for the process; wait array rebuilt each iteration from live children.
    unsafe {
        // Settings › Check now: its own short-lived process, beside a running Vitrine.
        if has("--check-update") {
            update::check_now();
            return Ok(());
        }
        let quit = Handle(CreateEventW(None, true, false, w!("Local\\VitrineQuit"))?);
        if has("--quit") {
            SetEvent(quit.0)?;
            // Components may run without a supervisor.
            for e in ["dock.exe", "menu-bar.exe", "search.exe", "launchpad.exe", "vitrine-explorer.exe"] {
                ui::appearance::launch(e, &["--quit"]);
            }
            return Ok(());
        }
        let _mutex = Handle(CreateMutexW(None, false, w!("Local\\Vitrine"))?);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        ResetEvent(quit.0)?;
        let safe = has("--safe");
        // Folders open in this copy's Files, if that was asked for (and nowhere if it is gone).
        if !safe {
            ui::default_files::sync(ui::appearance::load().default_files);
        }
        let all: [(&str, &str, &[&str]); 5] = [
            ("menu-bar.exe", "--no-menu-bar", &[]),
            ("dock.exe", "--no-dock", &[]),
            ("search.exe", "--no-search", &[]),
            // Waits hidden, so opening it is instant.
            ("launchpad.exe", "--no-launchpad", &["--background"]),
            // Files: ready for its first window.
            ("vitrine-explorer.exe", "--no-explorer", &["--background"]),
        ];
        let mut parts: Vec<Part> = all
            .into_iter()
            .filter(|(_, off, _)| !has(off))
            .map(|(exe, _, args)| Part { exe, args, child: None, policy: Policy::default() })
            .collect();
        for p in &mut parts {
            p.start(safe);
        }
        winkey::start();
        if !safe {
            update::background(|| STOPPING.load(std::sync::atomic::Ordering::Relaxed));
        }
        // Emergency exit, independent of every component's message loop.
        let keys = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
        let hotkey = RegisterHotKey(None, 1, keys, VK_BACK.0 as u32).is_ok();
        platform_windows::log::write(&format!("started, safe={safe}, emergency hotkey={hotkey}"));
        loop {
            let mut handles = vec![quit.0];
            let mut who = vec![];
            for (i, p) in parts.iter().enumerate() {
                if let Some(c) = &p.child {
                    handles.push(HANDLE(c.as_raw_handle()));
                    who.push(i);
                }
            }
            if who.is_empty() {
                platform_windows::log::write("no component left");
                break;
            }
            let r = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT).0 as usize;
            if r == 0 {
                break;
            }
            if r == handles.len() {
                let mut m = MSG::default();
                let mut out = false;
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    out |= m.message == WM_HOTKEY || m.message == WM_QUIT;
                }
                if out {
                    platform_windows::log::write("emergency hotkey");
                    break;
                }
                continue;
            }
            let Some(&i) = who.get(r.wrapping_sub(1)) else { break };
            let p = &mut parts[i];
            let code = p.child.as_mut().and_then(|c| c.wait().ok()).and_then(|s| s.code());
            p.child = None;
            // Exit code 0 is the user's own choice.
            if code == Some(0) {
                platform_windows::log::write(&format!("{} exited (code 0)", p.exe));
                continue;
            }
            let v = p.policy.crashed(Instant::now());
            platform_windows::log::write(&format!("{} crashed with {code:?}: {v:?}", p.exe));
            if v != Verdict::GiveUp {
                std::thread::sleep(Duration::from_millis(400));
                p.start(safe);
            }
        }
        winkey::stop();
        STOPPING.store(true, std::sync::atomic::Ordering::Relaxed);
        stop_all(&mut parts);
        // In case the menu bar held the notification icons: programs give them to Explorer again.
        let _ = PostMessageW(Some(HWND_BROADCAST), RegisterWindowMessageW(w!("TaskbarCreated")), WPARAM(0), LPARAM(0));
        platform_windows::log::write("stopped");
    }
    Ok(())
}

fn main() {
    platform_windows::log::start("vitrine", ui::appearance::data_dir());
    if let Err(e) = run() {
        platform_windows::log::fail(&e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crash_policy() {
        let t = Instant::now();
        let s = |n| t + Duration::from_secs(n);
        let mut p = Policy::default();
        assert_eq!(
            [p.crashed(s(0)), p.crashed(s(1)), p.crashed(s(2))],
            [Verdict::Restart, Verdict::Restart, Verdict::RestartSafe]
        );
        assert_eq!(
            [p.crashed(s(3)), p.crashed(s(4)), p.crashed(s(5))],
            [Verdict::RestartSafe, Verdict::RestartSafe, Verdict::GiveUp]
        );
        let mut p = Policy::default();
        for n in 0..10 {
            assert_eq!(p.crashed(s(n * 61)), Verdict::Restart);
        }
    }
}
