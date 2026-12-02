//! What is playing, through the documented system media session API. Runs only while a flyout is open.
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use windows::Media::Control::*;
use windows::Win32::System::Com::COINIT_MULTITHREADED;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playing {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub next: bool,
    pub previous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    Toggle,
    Next,
    Previous,
    /// Report again even if nothing changed.
    Refresh,
}

/// Dropping it ends the worker.
pub struct Media(Sender<Cmd>);

impl Media {
    /// `done` is called on the worker whenever the state changed.
    pub fn start(done: impl Fn(Option<Playing>) + Send + 'static) -> Self {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("media".into()).spawn(move || {
            if let Ok(_com) = platform_windows::ComApartment::new(COINIT_MULTITHREADED) {
                let _ = work(&rx, &done);
            }
        });
        Self(tx)
    }
    pub fn send(&self, c: Cmd) {
        let _ = self.0.send(c);
    }
}

type Session = GlobalSystemMediaTransportControlsSession;

fn app_of(s: &Session) -> String {
    s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default()
}
fn is_playing(s: &Session) -> bool {
    s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus())
        == Ok(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
}

/// The session to show: the one on show while it lasts, else one that plays, else what Windows calls current.
/// Windows' own choice jumps to any newcomer, a muted hover preview in a browser included.
fn pick(m: &GlobalSystemMediaTransportControlsSessionManager, keep: &str) -> Option<Session> {
    let all: Vec<Session> = m.GetSessions().ok()?.into_iter().collect();
    if let Some(s) = all.iter().find(|s| !keep.is_empty() && app_of(s) == keep) {
        return Some(s.clone());
    }
    all.iter().find(|s| is_playing(s)).cloned().or_else(|| m.GetCurrentSession().ok())
}

fn read(s: &Session) -> Option<Playing> {
    let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let i = s.GetPlaybackInfo().ok()?;
    let c = i.Controls().ok()?;
    let title = p.Title().ok()?.to_string();
    (!title.is_empty()).then(|| Playing {
        title,
        artist: p.Artist().map(|a| a.to_string()).unwrap_or_default(),
        playing: i.PlaybackStatus() == Ok(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing),
        next: c.IsNextEnabled().unwrap_or(false),
        previous: c.IsPreviousEnabled().unwrap_or(false),
    })
}

fn work(rx: &Receiver<Cmd>, done: &impl Fn(Option<Playing>)) -> windows::core::Result<()> {
    use std::sync::mpsc::RecvTimeoutError::*;
    let m = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()?;
    let mut last: Option<Option<Playing>> = None;
    let mut keep = String::new();
    // A new title of the same session, and since when: a hover preview changes it only for a moment.
    let mut seen: Option<(String, std::time::Instant)> = None;
    loop {
        let s = pick(&m, &keep);
        keep = s.as_ref().map(app_of).unwrap_or_default();
        let now = s.as_ref().and_then(read);
        let shown = last.clone().flatten();
        let settled = match (&now, &shown) {
            (Some(n), Some(o)) if n.title != o.title => {
                let since = match &seen {
                    Some((t, at)) if *t == n.title => *at,
                    _ => {
                        seen = Some((n.title.clone(), std::time::Instant::now()));
                        std::time::Instant::now()
                    }
                };
                since.elapsed() >= Duration::from_millis(2500)
            }
            _ => true,
        };
        if settled && last.as_ref() != Some(&now) {
            last = Some(now.clone());
            done(now);
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Cmd::Refresh) => last = None,
            Ok(c) => {
                // To the session on show, not to whatever Windows calls current now.
                if let Some(s) = pick(&m, &keep) {
                    let _ = match c {
                        Cmd::Toggle => s.TryTogglePlayPauseAsync(),
                        Cmd::Next => s.TrySkipNextAsync(),
                        Cmd::Previous | Cmd::Refresh => s.TrySkipPreviousAsync(),
                    }
                    .and_then(|o| o.join());
                }
            }
            Err(Timeout) => {}
            Err(Disconnected) => return Ok(()),
        }
    }
}
