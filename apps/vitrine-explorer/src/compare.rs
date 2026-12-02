//! Sheet that compares the two panes and copies what is missing or newer. It never deletes: replaced files go to
//! the Recycle Bin, and one undo takes everything back.
use crate::view::Hot;
use crate::work::Wake;
use file_system::compare::{self, Action, Diff, Report, State};
use file_system::human_size;
use file_system::ops::Op;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};
use ui::chrome::Ink;
use ui::lang::{fill, t};
use ui::{Canvas, Font, rect};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED;
use windows::core::Result;

const ROW: f32 = 30.0;
const HEAD: f32 = 84.0;
const FOOT: f32 = 58.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Row(usize),
    Right,
    Left,
    Both,
    Copy,
    Close,
    /// Inside the sheet, but nothing to press.
    Body,
}

pub struct Sheet {
    pub left: PathBuf,
    pub right: PathBuf,
    rx: Receiver<Report>,
    stop: Arc<AtomicBool>,
    report: Option<Report>,
    actions: Vec<Action>,
    /// Which sides the last preset brings up to date: right, left.
    preset: (bool, bool),
    scroll: f32,
    /// Height of the list as last drawn.
    view: f32,
    /// Chosen items that changed after the comparison; nothing is copied then.
    pub stale: usize,
}

impl Drop for Sheet {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

impl Sheet {
    pub fn start(left: &Path, right: &Path, wake: Wake) -> Self {
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (a, b, s) = (left.to_path_buf(), right.to_path_buf(), stop.clone());
        let _ = std::thread::Builder::new().name("compare".into()).spawn(move || {
            if tx.send(compare::compare(&a, &b, &s)).is_ok() {
                wake.post();
            }
        });
        Self {
            left: left.into(),
            right: right.into(),
            rx,
            stop,
            report: None,
            actions: vec![],
            preset: (true, false),
            scroll: 0.0,
            view: 300.0,
            stale: 0,
        }
    }
    pub fn receive(&mut self) {
        if let Ok(r) = self.rx.try_recv() {
            self.report = Some(r);
            self.choose(true, false);
        }
    }
    fn choose(&mut self, right: bool, left: bool) {
        self.preset = (right, left);
        if let Some(r) = &self.report {
            self.actions = r.diffs.iter().map(|d| d.suggest(right, left)).collect();
        }
    }
    pub fn scroll(&mut self, by: f32) {
        let n = self.actions.len() as f32 * ROW;
        self.scroll = (self.scroll + by).clamp(0.0, (n - self.view).max(0.0));
    }
    /// Operations to run, when the press means "go".
    pub fn press(&mut self, b: Button) -> Option<Vec<Op>> {
        match b {
            Button::Row(i) => {
                if let (Some(d), Some(a)) = (self.report.as_ref().and_then(|r| r.diffs.get(i)), self.actions.get_mut(i))
                {
                    let c = d.choices();
                    let k = c.iter().position(|x| x == a).unwrap_or(0);
                    *a = c[(k + 1) % c.len()];
                }
            }
            Button::Right => self.choose(true, false),
            Button::Left => self.choose(false, true),
            Button::Both => self.choose(true, true),
            Button::Copy => return self.ops(),
            Button::Close | Button::Body => {}
        }
        None
    }
    fn ops(&mut self) -> Option<Vec<Op>> {
        let r = self.report.as_ref()?;
        let chosen: Vec<(Diff, Action)> =
            r.diffs.iter().cloned().zip(self.actions.iter().copied()).filter(|x| x.1 != Action::Skip).collect();
        // What is copied over must still be what the table shows.
        let stale = chosen.iter().filter(|(d, _)| d.stale(&self.left, &self.right)).count();
        if stale > 0 {
            self.stale = stale;
            return None;
        }
        Some(compare::plan(&self.left, &self.right, &chosen))
    }

    pub fn draw(
        &self,
        c: &mut Canvas,
        ink: &Ink,
        hot: &Hot,
        size: (f32, f32),
        radius: f32,
        hits: &mut Vec<(D2D_RECT_F, Hot)>,
    ) -> Result<f32> {
        let (w, h) = size;
        c.rrect(rect(0.0, 0.0, w, h), radius, [0.0; 3], 0.45)?;
        let (bw, bh) = ((w - 80.0).min(920.0), h - 70.0);
        let (x, y) = ((w - bw) / 2.0, (h - bh) / 2.0);
        hits.push((rect(0.0, 0.0, w, h), Hot::Sheet(Button::Close)));
        hits.push((rect(x, y, bw, bh), Hot::Sheet(Button::Body)));
        c.rrect(rect(x, y, bw, bh), 16.0, ink.bg, 1.0)?;
        c.label(9000, Font::Heading, t("Compare"), rect(x + 20.0, y + 8.0, 200.0, 34.0), ink.fg)?;
        let how = t("By name, size and time of change; contents are not read.");
        c.label(9005, Font::Small, how, rect(x + 130.0, y + 8.0, bw - 520.0, 34.0), ink.dim)?;
        let half = (bw - 60.0) / 2.0;
        let name = |p: &Path| p.to_string_lossy().into_owned();
        c.label(9001, Font::Small, &name(&self.left), rect(x + 20.0, y + 46.0, half, 22.0), ink.dim)?;
        c.label(9002, Font::Small, &name(&self.right), rect(x + 40.0 + half, y + 46.0, half, 22.0), ink.dim)?;
        c.line(x + 14.0, y + HEAD - 8.0, x + bw - 14.0, y + HEAD - 7.0, ink.fg, 0.10)?;

        let list = rect(x + 10.0, y + HEAD, bw - 20.0, bh - HEAD - FOOT);
        let view = list.bottom - list.top;
        let note = match &self.report {
            None => Some(t("Comparing…")),
            Some(r) if r.diffs.is_empty() => Some(t("Both folders are the same.")),
            _ => None,
        };
        if let Some(n) = note {
            let tw = c.measure(9003, Font::Heading, n)?;
            let r = rect(x + (bw - tw) / 2.0, list.top, tw + 4.0, view);
            c.label(9004, Font::Heading, n, r, ink.dim)?;
        } else if let Some(r) = &self.report {
            // SAFETY: balanced clip, popped even after an error.
            unsafe { c.dc.PushAxisAlignedClip(&list, D2D1_ANTIALIAS_MODE_ALIASED) };
            let first = (self.scroll / ROW) as usize;
            let mut out = Ok(());
            for (k, (i, d)) in r.diffs.iter().enumerate().skip(first).take((view / ROW) as usize + 2).enumerate() {
                let top = list.top + i as f32 * ROW - self.scroll;
                let row = rect(list.left, top, list.right - list.left, ROW);
                let shown = D2D_RECT_F { top: row.top.max(list.top), bottom: row.bottom.min(list.bottom), ..row };
                hits.push((shown, Hot::Sheet(Button::Row(i))));
                out = out.and_then(|()| self.row(c, ink, hot, 9100 + k as u64 * 5, i, d, row));
            }
            // SAFETY: matches the push above.
            unsafe { c.dc.PopAxisAlignedClip() };
            out?;
        }

        let fy = y + bh - FOOT + 13.0;
        c.line(x + 14.0, y + bh - FOOT, x + bw - 14.0, y + bh - FOOT + 1.0, ink.fg, 0.10)?;
        let mut bx = x + 18.0;
        for (slot, label, b, on) in [
            (9010, t("Update the right"), Button::Right, self.preset == (true, false)),
            (9013, t("Update the left"), Button::Left, self.preset == (false, true)),
            (9016, t("Update both"), Button::Both, self.preset == (true, true)),
        ] {
            let lw = self.button(c, ink, hot, slot, label, bx, fy, (b, on, true), hits)?;
            bx += lw + 8.0;
        }
        let n = self.actions.iter().filter(|a| **a != Action::Skip).count();
        let cw = c.measure(9030, Font::Body, t("Copy"))? + 32.0;
        let zw = c.measure(9031, Font::Body, t("Close"))? + 32.0;
        let end = x + bw - 18.0;
        self.button(c, ink, hot, 9020, t("Copy"), end - cw, fy, (Button::Copy, n > 0, n > 0), hits)?;
        self.button(c, ink, hot, 9023, t("Close"), end - cw - zw - 8.0, fy, (Button::Close, false, true), hits)?;
        if let Some(r) = &self.report {
            let bytes: u64 = r
                .diffs
                .iter()
                .zip(&self.actions)
                .map(|(d, a)| match a {
                    Action::ToRight => d.left.unwrap_or(0),
                    Action::ToLeft => d.right.unwrap_or(0),
                    Action::Skip => 0,
                })
                .sum();
            let more = if r.partial { "+" } else { "" };
            let s = if self.stale > 0 {
                fill("{} chosen item(s) changed since the comparison. Close and compare again.", &[&self.stale])
            } else {
                format!(
                    "{}   {}{more}",
                    fill("{} to copy, {}", &[&n, &human_size(bytes)]),
                    fill("Same on both sides: {}", &[&r.same])
                )
            };
            let sw = c.measure(9026, Font::Small, &s)?;
            c.label(9027, Font::Small, &s, rect(x + bw - 20.0 - sw, y + 10.0, sw + 4.0, 30.0), ink.dim)?;
        }
        Ok(view)
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        c: &mut Canvas,
        ink: &Ink,
        hot: &Hot,
        slot: u64,
        label: &'static str,
        x: f32,
        y: f32,
        (b, on, enabled): (Button, bool, bool),
        hits: &mut Vec<(D2D_RECT_F, Hot)>,
    ) -> Result<f32> {
        let tw = c.measure(slot, Font::Body, label)?;
        let r = rect(x, y, tw + 32.0, 32.0);
        let (bg, a, fg) = if on { (ink.accent, 1.0, ink.on_accent) } else { (ink.fg, 0.08, ink.fg) };
        c.rrect(r, 9.0, bg, a)?;
        if enabled && *hot == Hot::Sheet(b) {
            c.rrect(r, 9.0, fg, 0.08)?;
        }
        c.label(slot + 1, Font::Body, label, rect(x + 16.0, y, tw + 2.0, 32.0), if enabled { fg } else { ink.dim })?;
        if enabled {
            hits.push((r, Hot::Sheet(b)));
        }
        Ok(tw + 32.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn row(&self, c: &mut Canvas, ink: &Ink, hot: &Hot, slot: u64, i: usize, d: &Diff, r: D2D_RECT_F) -> Result<()> {
        if *hot == Hot::Sheet(Button::Row(i)) {
            c.rrect(rect(r.left, r.top + 1.0, r.right - r.left, ROW - 2.0), 7.0, ink.fg, 0.05)?;
        }
        let w = r.right - r.left;
        let mut name = d.path.to_string_lossy().into_owned();
        if d.dir {
            name.push('\\');
        }
        c.label(slot, Font::Body, &name, rect(r.left + 10.0, r.top, w - 430.0, ROW), ink.fg)?;
        let state = match d.state {
            State::OnlyLeft => t("Only on the left"),
            State::OnlyRight => t("Only on the right"),
            State::NewerLeft => t("Newer on the left"),
            State::NewerRight => t("Newer on the right"),
            State::Differs => t("Different"),
            State::Unreadable => t("Not readable"),
        };
        c.label(slot + 1, Font::Small, state, rect(r.right - 412.0, r.top, 170.0, ROW), ink.dim)?;
        let (glyph, text, strong) = match self.actions.get(i) {
            Some(Action::ToRight) => ("\u{E72A}", t("Copy left to right"), true),
            Some(Action::ToLeft) => ("\u{E72B}", t("Copy right to left"), true),
            _ => ("\u{E738}", t("Skip"), false),
        };
        let col = if strong { ink.accent } else { ink.dim };
        c.glyph(slot + 2, rect(r.right - 232.0, r.top + 7.0, 16.0, 16.0), 0.9, glyph, col, 1.0)?;
        c.label(slot + 3, Font::Small, text, rect(r.right - 208.0, r.top, 200.0, ROW), col)?;
        Ok(())
    }
    pub fn drawn(&mut self, view: f32) {
        self.view = view;
    }
}
