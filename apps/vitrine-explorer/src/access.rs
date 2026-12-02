//! What screen readers see of a file list. Only rows in view (and the focused one) are elements; each
//! still reports its true position, so a folder of 100,000 files stays cheap to walk.
use crate::{Win, with};
use ui::uia::{self, Act, Info};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// wparam = action, lparam = item id.
pub const WM_ACT: u32 = WM_APP + 60;

pub struct Access(pub HWND);

fn id(x: &Win, pos: usize) -> Option<u64> {
    x.tab().at(pos).map(|e| uia::id_of(&e.name))
}

fn shown(x: &Win) -> Vec<usize> {
    let t = x.tab();
    let v = x.ui.geo(x.mode, x.preview, x.tabs.len()).visible(t.len(), t.scroll);
    let mut out: Vec<usize> = v.clone().collect();
    match t.focus {
        Some(f) if f < v.start => out.insert(0, f),
        Some(f) if f >= v.end && f < t.len() => out.push(f),
        _ => {}
    }
    out
}

fn find(x: &Win, want: u64) -> Option<usize> {
    shown(x).into_iter().find(|p| id(x, *p) == Some(want))
}

impl uia::Source for Access {
    fn name(&self) -> String {
        with(self.0, |x| x.tab().title()).unwrap_or_default()
    }
    fn is_list(&self) -> bool {
        true
    }
    fn ids(&self) -> Vec<u64> {
        with(self.0, |x| shown(x).into_iter().filter_map(|p| id(x, p)).collect()).unwrap_or_default()
    }
    fn info(&self, want: u64) -> Option<Info> {
        with(self.0, |x| {
            let p = find(x, want)?;
            let t = x.tab();
            let e = t.at(p)?;
            let mut r = x.ui.item_rect(x, p);
            let mut o = POINT::default();
            // SAFETY: own window.
            let focused = unsafe {
                let _ = ClientToScreen(x.hwnd, &mut o);
                GetFocus() == x.hwnd && t.focus == Some(p)
            };
            r = RECT { left: r.left + o.x, right: r.right + o.x, top: r.top + o.y, bottom: r.bottom + o.y };
            let v = x.ui.geo(x.mode, x.preview, x.tabs.len()).visible(t.len(), t.scroll);
            Some(Info {
                name: e.name.to_string(),
                rect: r,
                selected: t.selected.contains(&p),
                focused,
                offscreen: !v.contains(&p),
                place: (p + 1, t.len()),
                help: crate::view::kind(e),
                range: None,
            })
        })
        .flatten()
    }
    fn at(&self, px: i32, py: i32) -> Option<u64> {
        with(self.0, |x| {
            let mut p = POINT { x: px, y: py };
            // SAFETY: own window.
            unsafe {
                let _ = ScreenToClient(x.hwnd, &mut p);
            }
            shown(x)
                .into_iter()
                .find(|i| {
                    let r = x.ui.item_rect(x, *i);
                    (r.left..r.right).contains(&p.x) && (r.top..r.bottom).contains(&p.y)
                })
                .and_then(|i| id(x, i))
        })
        .flatten()
    }
    fn focus(&self) -> Option<u64> {
        with(self.0, |x| x.tab().focus.and_then(|f| id(x, f))).flatten()
    }
    fn act(&self, id: u64, a: Act) {
        // SAFETY: own window.
        unsafe {
            let _ = PostMessageW(Some(self.0), WM_ACT, WPARAM(a as usize), LPARAM(id as isize));
        }
    }
}

pub fn act(x: &mut Win, a: usize, want: u64) {
    let Some(p) = find(x, want) else { return };
    if a == Act::Invoke as usize {
        return x.open_pos(p);
    }
    let t = x.tab_mut();
    if a == Act::Select as usize {
        t.click(p, false, false);
    } else if a == Act::Add as usize {
        t.selected.insert(p);
    } else if a == Act::Remove as usize {
        t.selected.remove(&p);
    } else {
        t.focus = Some(p);
    }
    x.dirty();
}

/// Raises events for what changed since the last frame. No borrow may be held.
pub fn tell(h: HWND) {
    let Some((list, old, new)) = with(h, |x| {
        let new = (x.tab().focus.and_then(|f| id(x, f)), x.tab().len());
        (x.access.clone(), std::mem::replace(&mut x.told, new), new)
    }) else {
        return;
    };
    if old.1 != new.1 {
        list.changed();
    }
    if old.0 != new.0 && new.0.is_some() {
        list.focus_changed();
    }
}
