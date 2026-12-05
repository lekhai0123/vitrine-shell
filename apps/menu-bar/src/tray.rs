//! Notification-area icons of other programs, shown in the menu bar. Optional and experimental.
//!
//! Programs register their icons with `Shell_NotifyIcon`, which sends them to the first top-level window of the
//! class "Shell_TrayWnd". This module creates such a window, the way alternative shells do, keeps a copy of
//! every icon and passes every message on to Explorer unchanged. Explorer may not take what is passed on, so
//! whenever the copy ends, the documented "TaskbarCreated" broadcast asks programs to add their icons to
//! Explorer again. Clicks are delivered to a program the documented way: its callback message, as
//! `Shell_NotifyIcon` describes for each NOTIFYICON_VERSION.
use platform_windows::wide;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Signature of the data `Shell_NotifyIcon` sends (TRAYNOTIFYDATAW in shell32).
const SIGNATURE: u32 = 0x3475_3423;
/// WM_COPYDATA kind for notification icons.
const NOTIFY: usize = 1;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
const NIF_STATE: u32 = 8;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 1;
const NIN_SELECT: u32 = WM_USER;
/// WM_COPYDATA kind of `Shell_NotifyIconGetRect`: where is this icon?
const ICON_RECT: usize = 3;
/// Keeps the window first among windows of its class.
const T_RAISE: usize = 1;
/// Once more, a moment after another window came to the front.
const T_RAISE_AGAIN: usize = 2;

thread_local!(static TRAY: std::cell::Cell<isize> = const { std::cell::Cell::new(0) });

/// Another window came to the front. Opening Start or Task Manager brings Explorer's taskbar ahead of ours, and a
/// program started from there registers its icon with whichever window FindWindow finds first: we get ahead again
/// at once, and once more a moment later, instead of within the next three seconds.
unsafe extern "system" fn front_changed(
    _: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let h = HWND(TRAY.get() as _);
    if !h.is_invalid() {
        raise(h);
        // SAFETY: own window.
        unsafe {
            let _ = SetTimer(Some(h), T_RAISE_AGAIN, 300, None);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Icon {
    pub hwnd: isize,
    pub id: u32,
    pub guid: Option<GUID>,
    pub callback: u32,
    /// Our own copy, destroyed with the entry.
    pub icon: isize,
    pub tip: String,
    pub hidden: bool,
    pub version: u32,
    /// Changes whenever the picture changes, so a cached bitmap can be told apart.
    pub serial: u64,
}

impl Icon {
    fn same(&self, hwnd: isize, id: u32, guid: Option<GUID>) -> bool {
        match (guid, self.guid) {
            (Some(a), Some(b)) => a == b,
            _ => self.hwnd == hwnd && self.id == id,
        }
    }
}

pub type Icons = Arc<Mutex<Vec<Icon>>>;

/// Where each icon is on screen (physical pixels): (window, id, guid, rect). Icons in the overflow menu are given
/// the place of its button. Set by the menu bar whenever it draws.
static PLACES: Mutex<Vec<Place>> = Mutex::new(vec![]);

/// An icon's window, id and guid, and where it is.
pub type Place = (isize, u32, Option<GUID>, RECT);

pub fn set_places(p: Vec<Place>) {
    *PLACES.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// The answer to `Shell_NotifyIconGetRect`, which many programs use to place their menu or window by their icon.
/// The request (WINNOTIFYICONIDENTIFIER): magic, what (1: top left corner, 2: width and height), size, padding,
/// window as 32 bits, id, guid. The answer is the pair as MAKELPARAM.
fn icon_rect(b: &[u8]) -> Option<isize> {
    if b.len() < 40 || u32_at(b, 0) != SIGNATURE {
        return None;
    }
    let (corner, hwnd, id) = (u32_at(b, 4), u32_at(b, 16), u32_at(b, 20));
    // Read as `apply` reads it, so the two compare equal.
    let g: [u8; 16] = b[24..40].try_into().ok()?;
    let guid = (g.iter().any(|x| *x != 0)).then(|| GUID::from_u128(u128::from_le_bytes(g)));
    let places = PLACES.lock().unwrap_or_else(|e| e.into_inner());
    let r = places
        .iter()
        .find(|(w, i, gd, _)| match (guid, *gd) {
            (Some(a), Some(b)) => a == b,
            _ => *w as u32 == hwnd && *i == id,
        })
        .map(|p| p.3)?;
    let (x, y) = if corner == 2 { (r.right - r.left, r.bottom - r.top) } else { (r.left, r.top) };
    Some(((y as u32 & 0xFFFF) << 16 | (x as u32 & 0xFFFF)) as i32 as isize)
}

/// The tray window, on its own thread: programs send to it with SendMessage and wait, and our forwarding to
/// Explorer must never stall the menu bar.
pub struct Host {
    pub icons: Icons,
    thread: Option<(u32, std::thread::JoinHandle<()>)>,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some((tid, t)) = self.thread.take() {
            // SAFETY: plain thread message.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = t.join();
        }
        for i in lock(&self.icons).drain(..) {
            destroy(i.icon);
        }
        // Explorer may not have taken every change passed on to it: programs add their icons there again.
        announce();
    }
}

fn lock(i: &Icons) -> std::sync::MutexGuard<'_, Vec<Icon>> {
    i.lock().unwrap_or_else(|e| e.into_inner())
}

fn destroy(icon: isize) {
    if icon != 0 {
        // SAFETY: our own copy.
        unsafe {
            let _ = DestroyIcon(HICON(icon as _));
        }
    }
}

struct Ctx {
    icons: Icons,
    /// The menu bar, told when something changed.
    bar: isize,
    msg: u32,
    /// Our own TaskbarCreated broadcast comes back to us; that one is not answered again.
    echo: bool,
    serial: u64,
    /// Icon messages waiting to be passed on to Explorer: (sender, data).
    later: Vec<(usize, Vec<u8>)>,
    /// Icons added to us and not (yet) to Explorer, with what Explorer would need to add them.
    held: Vec<Held>,
    /// Timer ticks left in which we watch that Explorer does not come ahead (see T_GUARD).
    guard: u32,
}

/// An icon added to us. Explorer is only told about it when the program shows a notification (NIF_INFO), which
/// Explorer displays: every change of Explorer's icons brings its taskbar ahead of ours, and a program's next call
/// goes to whichever comes first. Programs add their icons to Explorer again when we stop (TaskbarCreated).
struct Held {
    hwnd: isize,
    id: u32,
    guid: Option<GUID>,
    /// The add, the version, and the latest changes, to replay to Explorer when it is needed; empty once it was.
    sent: Vec<(usize, Vec<u8>)>,
    in_explorer: bool,
}

const NIF_INFO: u32 = 0x10;
/// Changes kept for a replay, besides the add and the version.
const KEEP: usize = 16;

/// Message, window, id, flags and guid of a notification-icon message, if it is one.
fn header(b: &[u8]) -> Option<(u32, isize, u32, u32, Option<GUID>)> {
    if u32_at(b, 0) != SIGNATURE || b.len() < 288 {
        return None;
    }
    let n = 8;
    let flags = u32_at(b, n + 12);
    let guid = (flags & NIF_GUID != 0 && b.len() >= n + 952)
        .then(|| GUID::from_u128(u128::from_le_bytes(b[n + 936..n + 952].try_into().unwrap_or([0; 16]))));
    Some((u32_at(b, 4), u32_at(b, n + 4) as isize, u32_at(b, n + 8), flags, guid))
}

/// Decides what of an icon message Explorer gets, and when (into `later`).
fn route(c: &mut Ctx, sender: usize, b: Vec<u8>) {
    let Some((message, hwnd, id, flags, guid)) = header(&b) else {
        c.later.push((sender, b));
        return;
    };
    let same = |h: &Held| match (guid, h.guid) {
        (Some(a), Some(g)) => a == g,
        _ => h.hwnd == hwnd && h.id == id,
    };
    let at = c.held.iter().position(same);
    let info = flags & NIF_INFO != 0;
    match (message, at) {
        // NIM_ADD: held back; one added again (after TaskbarCreated) that Explorer has goes there too.
        (0, at) => {
            let in_explorer = at.is_some_and(|i| c.held[i].in_explorer);
            if let Some(i) = at {
                c.held.remove(i);
            }
            if in_explorer {
                c.later.push((sender, b));
                c.held.push(Held { hwnd, id, guid, sent: vec![], in_explorer });
            } else {
                c.held.push(Held { hwnd, id, guid, sent: vec![(sender, b)], in_explorer });
                if info {
                    reveal(c, c.held.len() - 1);
                }
            }
        }
        // NIM_DELETE of an icon of ours.
        (2, Some(i)) => {
            if c.held.remove(i).in_explorer {
                c.later.push((sender, b));
            }
        }
        // NIM_MODIFY, NIM_SETVERSION of an icon of ours.
        (_, Some(i)) => {
            let h = &mut c.held[i];
            if h.in_explorer {
                c.later.push((sender, b));
            } else {
                if message == 1 && h.sent.len() >= 2 + KEEP {
                    h.sent.remove(2);
                }
                h.sent.push((sender, b));
                if info {
                    reveal(c, i);
                }
            }
        }
        // An icon added before we started, which Explorer has.
        (_, None) => c.later.push((sender, b)),
    }
}

/// A held icon shows a notification: Explorer gets the icon, as it was added and changed since, then keeps up.
fn reveal(c: &mut Ctx, i: usize) {
    let h = &mut c.held[i];
    h.in_explorer = true;
    c.later.append(&mut h.sent);
}

/// Icon messages go on to Explorer a moment later, in order. Explorer brings its taskbar ahead of ours whenever it
/// changes its icons, and a program's next call goes to whichever comes first: Tailscale deletes a stale icon and
/// adds its own right after, so passing the delete on at once sent the add to Explorer.
const T_FORWARD: usize = 3;
const T_GUARD: usize = 4;
const FORWARD_MS: u32 = 250;

thread_local!(static CTX: std::cell::RefCell<Option<Ctx>> = const { std::cell::RefCell::new(None) });

/// The documented broadcast after which programs add their notification icons again.
pub fn announce() {
    // SAFETY: registered message without pointers.
    unsafe {
        let _ = PostMessageW(Some(HWND_BROADCAST), taskbar_created(), WPARAM(0), LPARAM(0));
    }
}

pub fn taskbar_created() -> u32 {
    // SAFETY: literal name.
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// Explorer's own tray window: the one of that class that is not ours.
pub fn explorer_tray(me: HWND) -> Option<HWND> {
    let mut after: Option<HWND> = None;
    loop {
        // SAFETY: lookup only.
        let h = unsafe { FindWindowExW(None, after, w!("Shell_TrayWnd"), None) }.ok()?;
        if h != me {
            let mut pid = 0;
            // SAFETY: plain query.
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if pid != std::process::id() {
                return Some(h);
            }
        }
        after = Some(h);
    }
}

impl Host {
    /// `bar` gets `msg` posted whenever the icons changed.
    pub fn start(bar: HWND, msg: u32) -> Self {
        let icons: Icons = Default::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let (i2, b) = (icons.clone(), bar.0 as isize);
        let t = std::thread::Builder::new().name("tray".into()).spawn(move || {
            // SAFETY: plain query.
            let _ = tx.send(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() });
            run(i2, b, msg);
        });
        let thread = t.ok().and_then(|t| rx.recv().ok().map(|id| (id, t)));
        Self { icons, thread }
    }
}

fn run(icons: Icons, bar: isize, msg: u32) {
    // SAFETY: window and timer owned by this thread; the loop ends on WM_QUIT.
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let inst: HINSTANCE = inst.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        // Topmost, so it comes before Explorer's in the search programs use; never shown.
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let h = match CreateWindowExW(
            ex,
            w!("Shell_TrayWnd"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                platform_windows::log::write(&format!("tray: no window ({e})"));
                return;
            }
        };
        platform_windows::log::write("tray: receiving notification icons");
        CTX.set(Some(Ctx { icons, bar, msg, echo: true, serial: 0, later: vec![], held: vec![], guard: 0 }));
        raise(h);
        let _ = SetTimer(Some(h), T_RAISE, 3000, None);
        TRAY.set(h.0 as isize);
        use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent};
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(front_changed),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        // Programs that were running already add their icons again on this documented broadcast.
        let _ = PostMessageW(Some(HWND_BROADCAST), taskbar_created(), WPARAM(0), LPARAM(0));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        platform_windows::log::write("tray: stopped");
        if !hook.is_invalid() {
            let _ = UnhookWinEvent(hook);
        }
        TRAY.set(0);
        let _ = DestroyWindow(h);
        CTX.take();
    }
}

/// Keeps our window ahead of Explorer's in z-order, which decides what FindWindow finds first; mirrors its
/// position for programs that look where the taskbar is.
/// After Explorer handled something we passed on: ahead again now, and once more a moment later in case it moves
/// its taskbar afterwards.
fn after_explorer(h: HWND) {
    raise(h);
    // SAFETY: own window.
    unsafe {
        let _ = SetTimer(Some(h), T_RAISE_AGAIN, 50, None);
    }
}

fn raise(h: HWND) {
    // SAFETY: own window; plain queries.
    unsafe {
        let mut r = RECT::default();
        if let Some(t) = explorer_tray(h) {
            let _ = GetWindowRect(t, &mut r);
        }
        let f = SWP_NOACTIVATE | SWP_HIDEWINDOW;
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, f);
    }
}

fn text(b: &[u8], at: usize, chars: usize) -> String {
    let end = (at + chars * 2).min(b.len());
    let w: Vec<u16> =
        b.get(at..end).unwrap_or_default().as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    platform_windows::from_wide(&w)
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

/// Applies one notification-icon message (NOTIFYICONDATA in its 32-bit layout, as shell32 sends it). Returns what
/// the program is told, as Explorer would tell it: changing or deleting an icon it never added fails. The icon is
/// still kept from such a change (it was added to Explorer before we started), and programs such as Tailscale
/// answer the failure by adding it again in full, with the message their clicks need.
fn apply(c: &mut Ctx, b: &[u8]) -> bool {
    if u32_at(b, 0) != SIGNATURE || b.len() < 288 {
        return true;
    }
    let message = u32_at(b, 4);
    let n = 8;
    let hwnd = u32_at(b, n + 4) as isize;
    let id = u32_at(b, n + 8);
    let flags = u32_at(b, n + 12);
    let guid = (flags & NIF_GUID != 0 && b.len() >= n + 952)
        .then(|| GUID::from_u128(u128::from_le_bytes(b[n + 936..n + 952].try_into().unwrap_or([0; 16]))));
    let mut icons = lock(&c.icons);
    let at = icons.iter().position(|i| i.same(hwnd, id, guid));
    match message {
        // NIM_DELETE
        2 => {
            let Some(i) = at else { return false };
            destroy(icons.remove(i).icon);
        }
        // NIM_ADD, NIM_MODIFY
        0 | 1 => {
            let i = match at {
                Some(i) => i,
                None => {
                    icons.push(Icon {
                        hwnd,
                        id,
                        guid,
                        callback: 0,
                        icon: 0,
                        tip: String::new(),
                        hidden: false,
                        version: 0,
                        serial: 0,
                    });
                    icons.len() - 1
                }
            };
            let e = &mut icons[i];
            if flags & NIF_MESSAGE != 0 {
                e.callback = u32_at(b, n + 16);
            }
            if flags & NIF_ICON != 0 {
                destroy(e.icon);
                // SAFETY: icon handles are valid in every process of the session; we keep a copy of our own.
                e.icon = unsafe { CopyIcon(HICON(u32_at(b, n + 20) as isize as _)) }.map_or(0, |h| h.0 as isize);
                c.serial += 1;
                e.serial = c.serial;
            }
            if flags & NIF_TIP != 0 {
                e.tip = text(b, n + 24, 128);
            }
            if flags & NIF_STATE != 0 {
                let (state, mask) = (u32_at(b, n + 280), u32_at(b, n + 284));
                if mask & NIS_HIDDEN != 0 {
                    e.hidden = state & NIS_HIDDEN != 0;
                }
            }
        }
        // NIM_SETVERSION
        4 => {
            let Some(i) = at else { return false };
            icons[i].version = u32_at(b, n + 800);
        }
        _ => return true,
    }
    drop(icons);
    // SAFETY: posting to our menu bar.
    unsafe {
        let _ = PostMessageW(Some(HWND(c.bar as _)), c.msg, WPARAM(0), LPARAM(0));
    }
    // A change of an icon we did not know.
    !(message == 1 && at.is_none())
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwarding and plain queries; the COPYDATASTRUCT is valid while we handle the message.
    unsafe {
        if m == WM_TIMER && w.0 == T_FORWARD {
            let _ = KillTimer(Some(h), T_FORWARD);
            let later = CTX.with_borrow_mut(|c| c.as_mut().map(|c| std::mem::take(&mut c.later)).unwrap_or_default());
            if let Some(t) = explorer_tray(h) {
                for (sender, mut b) in later {
                    let c = COPYDATASTRUCT { dwData: NOTIFY, cbData: b.len() as u32, lpData: b.as_mut_ptr().cast() };
                    let mut r = 0usize;
                    let _ = SendMessageTimeoutW(
                        t,
                        WM_COPYDATA,
                        WPARAM(sender),
                        LPARAM(&c as *const _ as isize),
                        SMTO_ABORTIFHUNG,
                        3000,
                        Some(&mut r),
                    );
                }
                after_explorer(h);
                // Explorer comes ahead some 50 ms after it changed its icons: watch closely for a second.
                CTX.with_borrow_mut(|c| {
                    if let Some(c) = c {
                        c.guard = 100;
                    }
                });
                let _ = SetTimer(Some(h), T_GUARD, 10, None);
            }
            return LRESULT(0);
        }
        if m == WM_TIMER && w.0 == T_GUARD {
            let left = CTX.with_borrow_mut(|c| {
                c.as_mut().map_or(0, |c| {
                    c.guard = c.guard.saturating_sub(1);
                    c.guard
                })
            });
            if FindWindowW(w!("Shell_TrayWnd"), None).ok() != Some(h) {
                raise(h);
            }
            if left == 0 {
                let _ = KillTimer(Some(h), T_GUARD);
            }
            return LRESULT(0);
        }
        if m == WM_TIMER && w.0 == T_RAISE_AGAIN {
            let _ = KillTimer(Some(h), T_RAISE_AGAIN);
            raise(h);
            return LRESULT(0);
        }
        if m == WM_TIMER && w.0 == T_RAISE {
            raise(h);
            // Icons of programs that ended without saying so.
            CTX.with_borrow_mut(|c| {
                if let Some(c) = c {
                    let mut i = lock(&c.icons);
                    let n = i.len();
                    i.retain(|x| {
                        let alive = IsWindow(Some(HWND(x.hwnd as _))).as_bool();
                        if !alive {
                            destroy(x.icon);
                        }
                        alive
                    });
                    if i.len() != n {
                        let _ = PostMessageW(Some(HWND(c.bar as _)), c.msg, WPARAM(0), LPARAM(0));
                    }
                }
            });
            return LRESULT(0);
        }
        if m == taskbar_created() {
            // Explorer restarted and programs went to its new window: get ahead again and ask once more.
            let again = CTX.with_borrow_mut(|c| c.as_mut().is_some_and(|c| !std::mem::replace(&mut c.echo, false)));
            raise(h);
            if again {
                CTX.with_borrow_mut(|c| {
                    if let Some(c) = c {
                        c.echo = true;
                    }
                });
                let _ = PostMessageW(Some(HWND_BROADCAST), taskbar_created(), WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        let real = explorer_tray(h);
        if m == WM_COPYDATA && l.0 != 0 {
            let c = &*(l.0 as *const COPYDATASTRUCT);
            // Explorer's taskbar may be hidden and cannot know where we show the icon: we answer.
            if c.dwData == ICON_RECT && !c.lpData.is_null() && c.cbData < 4096 {
                let b = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize);
                if let Some(r) = icon_rect(b) {
                    return LRESULT(r);
                }
            }
            if c.dwData == NOTIFY && !c.lpData.is_null() && c.cbData < 65_536 {
                let b = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize).to_vec();
                let mut ok = true;
                CTX.with_borrow_mut(|x| {
                    if let Some(x) = x {
                        ok = apply(x, &b);
                        // What Explorer gets of it, unchanged, goes once the program is done (see T_FORWARD).
                        route(x, w.0, b);
                    }
                });
                if CTX.with_borrow(|x| x.as_ref().is_some_and(|x| !x.later.is_empty())) {
                    let _ = SetTimer(Some(h), T_FORWARD, FORWARD_MS, None);
                }
                // An icon added again after our broadcast already exists there; for the program it worked.
                return LRESULT(ok as isize);
            }
            // Everything else goes to Explorer at once, unchanged: the program waits for its answer.
            let mut r = 0usize;
            if let Some(t) = real {
                let _ = SendMessageTimeoutW(t, m, w, l, SMTO_ABORTIFHUNG, 3000, Some(&mut r));
                after_explorer(h);
            }
            return LRESULT(r as isize);
        }
        // What programs send to the taskbar: commands and private messages. The window's own life
        // (creation, sizing, painting) stays ours.
        if (m == WM_COMMAND || m >= WM_USER)
            && let Some(t) = real
        {
            let mut r = 0usize;
            let _ = SendMessageTimeoutW(t, m, w, l, SMTO_ABORTIFHUNG, 3000, Some(&mut r));
            after_explorer(h);
            return LRESULT(r as isize);
        }
        DefWindowProcW(h, m, w, l)
    }
}

/// Mouse buttons on an icon, as the program expects them for its NOTIFYICON_VERSION.
pub fn click(i: &Icon, right: bool, double: bool, at: POINT) {
    let h = HWND(i.hwnd as _);
    let send = |msg: u32| {
        let (wp, lp) = if i.version >= 4 {
            (
                ((at.y as u32 & 0xFFFF) << 16 | (at.x as u32 & 0xFFFF)) as usize,
                ((i.id & 0xFFFF) << 16 | (msg & 0xFFFF)) as isize,
            )
        } else {
            (i.id as usize, msg as isize)
        };
        // SAFETY: posting to the program's own window; a program running as administrator refuses us.
        unsafe { PostMessageW(Some(h), i.callback, WPARAM(wp), LPARAM(lp)).is_ok() }
    };
    // SAFETY: the click on our bar was the last input, which lets us hand the foreground on.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
    }
    let ok = if right {
        // From NOTIFYICON_VERSION (3) on, the menu is asked for with WM_CONTEXTMENU; some programs (Qt ones, such as
        // Garena) wait for nothing else.
        send(WM_RBUTTONDOWN) && send(WM_RBUTTONUP) && (i.version < 3 || send(WM_CONTEXTMENU))
    } else if double {
        send(WM_LBUTTONDBLCLK) && send(WM_LBUTTONUP)
    } else {
        send(WM_LBUTTONDOWN) && send(WM_LBUTTONUP) && (i.version < 3 || send(NIN_SELECT))
    };
    if !ok {
        platform_windows::log::write("tray: a program did not take the click (running as administrator?)");
    }
    let _ = wide;
}

/// Icons drawn white for the dark Windows taskbar (speaker, network, Meet Now, many apps' own) vanish on a light
/// bar: when nearly all of an icon is white or light grey, those pixels take `ink` (the bar's text colour), keeping
/// their transparency; coloured parts (a red cross, a badge) stay as they are. `px` is premultiplied BGRA.
pub fn ink_light(px: &mut [u8], ink: [f32; 3]) {
    let (v, _) = px.as_chunks_mut::<4>();
    // Unpremultiplied colour of a pixel, if it can be seen.
    let colour = |p: &[u8; 4]| {
        (p[3] > 40).then(|| {
            let a = p[3] as f32 / 255.0;
            [p[2] as f32 / a, p[1] as f32 / a, p[0] as f32 / a]
        })
    };
    let pale = |c: [f32; 3]| {
        let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        hi - lo < 40.0 && lo > 170.0
    };
    let seen: Vec<[f32; 3]> = v.iter().filter_map(colour).collect();
    if seen.is_empty() || seen.iter().filter(|c| pale(**c)).count() * 100 < seen.len() * 80 {
        return;
    }
    for p in v.iter_mut() {
        // Faint edge pixels count as pale too, so the outline is inked with the rest.
        let a = p[3] as f32 / 255.0;
        if a == 0.0 || colour(p).is_some_and(|c| !pale(c)) {
            continue;
        }
        let [r, g, b] = ink.map(|x| (x * 255.0 * a).round() as u8);
        (p[0], p[1], p[2]) = (b, g, r);
    }
}

/// Pixels of an icon at `n` pixels, premultiplied.
pub fn pixels(icon: isize, n: i32) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::*;
    // SAFETY: our own icon copy; GDI objects released.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: n,
                biHeight: -n,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let out = CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok().and_then(|bmp| {
            let old = SelectObject(dc, bmp.into());
            let ok = DrawIconEx(dc, 0, 0, HICON(icon as _), n, n, 0, None, DI_NORMAL).is_ok();
            SelectObject(dc, old);
            let px = std::slice::from_raw_parts(bits as *const u8, (n * n * 4) as usize).to_vec();
            let _ = DeleteObject(bmp.into());
            ok.then_some(px)
        });
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let mut px = out?;
        let (v, _) = px.as_chunks_mut::<4>();
        if v.iter().all(|p| p[3] == 0) {
            v.iter_mut().filter(|p| p[0] | p[1] | p[2] != 0).for_each(|p| p[3] = 255);
        }
        Some(px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The 32-bit NOTIFYICONDATAW layout as shell32 sends it.
    fn message(kind: u32, hwnd: u32, id: u32, flags: u32, tip: &str) -> Vec<u8> {
        let mut b = vec![0u8; 8 + 956];
        b[0..4].copy_from_slice(&SIGNATURE.to_le_bytes());
        b[4..8].copy_from_slice(&kind.to_le_bytes());
        b[8..12].copy_from_slice(&956u32.to_le_bytes());
        b[12..16].copy_from_slice(&hwnd.to_le_bytes());
        b[16..20].copy_from_slice(&id.to_le_bytes());
        b[20..24].copy_from_slice(&flags.to_le_bytes());
        b[24..28].copy_from_slice(&(WM_APP + 7).to_le_bytes());
        for (k, u) in tip.encode_utf16().enumerate() {
            b[32 + 2 * k..34 + 2 * k].copy_from_slice(&u.to_le_bytes());
        }
        b
    }
    #[test]
    fn add_modify_hide_delete() {
        let mut c = Ctx {
            icons: Default::default(),
            bar: 0,
            msg: 0,
            echo: false,
            serial: 0,
            later: vec![],
            held: vec![],
            guard: 0,
        };
        apply(&mut c, &message(0, 0x1234, 7, NIF_MESSAGE | NIF_TIP, "Đồng bộ"));
        apply(&mut c, &message(0, 0x1234, 8, NIF_TIP, "Other"));
        {
            let i = lock(&c.icons);
            assert_eq!(i.len(), 2);
            assert_eq!((i[0].tip.as_str(), i[0].callback), ("Đồng bộ", WM_APP + 7));
        }
        // Changing an icon we know works; deleting or versioning one we do not fails, as in Explorer.
        assert!(apply(&mut c, &message(1, 0x1234, 7, NIF_TIP, "Đang tải")));
        assert!(!apply(&mut c, &message(2, 0x4321, 1, 0, "")));
        let mut hide = message(1, 0x1234, 7, NIF_STATE, "");
        hide[8 + 280..8 + 284].copy_from_slice(&NIS_HIDDEN.to_le_bytes());
        hide[8 + 284..8 + 288].copy_from_slice(&NIS_HIDDEN.to_le_bytes());
        apply(&mut c, &hide);
        let mut ver = message(4, 0x1234, 7, 0, "");
        ver[8 + 800..8 + 804].copy_from_slice(&4u32.to_le_bytes());
        apply(&mut c, &ver);
        {
            let i = lock(&c.icons);
            assert_eq!((i[0].tip.as_str(), i[0].hidden, i[0].version), ("Đang tải", true, 4));
        }
        apply(&mut c, &message(2, 0x1234, 8, 0, ""));
        assert_eq!(lock(&c.icons).len(), 1);
        // Not ours: wrong signature.
        let mut bad = message(0, 1, 1, 0, "");
        bad[0] = 0;
        apply(&mut c, &bad);
        assert_eq!(lock(&c.icons).len(), 1);
        // A change of an icon added to Explorer before us: kept, but the program is told it failed, so that it adds
        // the icon again in full; then it works.
        assert!(!apply(&mut c, &message(1, 0x5555, 3, NIF_TIP, "Tailscale")));
        assert_eq!(lock(&c.icons).len(), 2);
        assert!(apply(&mut c, &message(0, 0x5555, 3, NIF_MESSAGE, "")));
        assert!(apply(&mut c, &message(1, 0x5555, 3, NIF_TIP, "Tailscale")));
        assert_eq!(lock(&c.icons).len(), 2);
    }

    /// Explorer is not touched by icons added to us, until one shows a notification; then it gets the icon as
    /// added and changed, and keeps up. Icons it had before us are passed on as they come.
    #[test]
    fn explorer_gets_icons_only_for_notifications() {
        let mut c = Ctx {
            icons: Default::default(),
            bar: 0,
            msg: 0,
            echo: false,
            serial: 0,
            later: vec![],
            held: vec![],
            guard: 0,
        };
        let kinds = |c: &mut Ctx| std::mem::take(&mut c.later).iter().map(|(_, b)| u32_at(b, 4)).collect::<Vec<_>>();
        route(&mut c, 1, message(0, 0x10, 1, NIF_MESSAGE, ""));
        route(&mut c, 1, message(4, 0x10, 1, 0, ""));
        route(&mut c, 1, message(1, 0x10, 1, NIF_TIP, "a"));
        assert!(kinds(&mut c).is_empty(), "nothing reaches Explorer");
        route(&mut c, 1, message(1, 0x10, 1, NIF_INFO, "hello"));
        assert_eq!(kinds(&mut c), [0, 4, 1, 1], "add, version, change, notification");
        route(&mut c, 1, message(1, 0x10, 1, NIF_TIP, "b"));
        route(&mut c, 1, message(2, 0x10, 1, 0, ""));
        assert_eq!(kinds(&mut c), [1, 2], "then it keeps up");
        // Never shown in Explorer: deleted without telling it.
        route(&mut c, 1, message(0, 0x20, 1, NIF_MESSAGE, ""));
        route(&mut c, 1, message(2, 0x20, 1, 0, ""));
        assert!(kinds(&mut c).is_empty());
        // Added before we started: Explorer has it.
        route(&mut c, 1, message(1, 0x30, 1, NIF_TIP, "x"));
        assert_eq!(kinds(&mut c), [1]);
        assert!(c.held.is_empty());
    }

    /// White icons are inked on a light bar; coloured ones, and coloured parts, are left alone.
    #[test]
    fn inks_white_icons_only() {
        let ink = [0.1, 0.1, 0.1];
        // A white glyph with a red dot, and transparent background.
        let mut px = [
            [255u8, 255, 255, 255],
            [255, 255, 255, 255],
            [255, 255, 255, 255],
            [255, 255, 255, 255],
            [255, 255, 255, 255],
            [0, 0, 255, 255],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
        ]
        .concat();
        ink_light(&mut px, ink);
        assert_eq!(&px[0..4], &[26, 26, 26, 255]);
        assert_eq!(&px[20..24], &[0, 0, 255, 255], "the red dot stays");
        assert_eq!(&px[24..32], &[0; 8]);
        // A coloured icon is not touched.
        let mut c = [[200u8, 120, 30, 255], [255, 255, 255, 255]].concat();
        let before = c.clone();
        ink_light(&mut c, ink);
        assert_eq!(c, before);
    }

    /// `Shell_NotifyIconGetRect` asks twice, for the top left corner and for the size; icons are found by window and id, or by guid.
    #[test]
    fn answers_where_an_icon_is() {
        let ask = |corner: u32, hwnd: u32, id: u32, guid: [u8; 16]| {
            let mut b = vec![];
            for v in [SIGNATURE, corner, 40, 0, hwnd, id] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&guid);
            icon_rect(&b)
        };
        let g = [7u8; 16];
        set_places(vec![
            (0x1234, 5, None, RECT { left: 100, top: 0, right: 130, bottom: 30 }),
            (
                0x9999,
                1,
                Some(GUID::from_u128(u128::from_le_bytes(g))),
                RECT { left: 200, top: 0, right: 230, bottom: 30 },
            ),
        ]);
        let xy = |r: Option<isize>| r.map(|v| (v & 0xFFFF, (v >> 16) & 0xFFFF));
        assert_eq!(xy(ask(1, 0x1234, 5, [0; 16])), Some((100, 0)));
        assert_eq!(xy(ask(2, 0x1234, 5, [0; 16])), Some((30, 30)));
        assert_eq!(xy(ask(1, 0, 0, g)), Some((200, 0)));
        assert_eq!(ask(1, 0x1234, 6, [0; 16]), None);
        assert_eq!(icon_rect(&[0u8; 40]), None);
        set_places(vec![]);
    }
}
