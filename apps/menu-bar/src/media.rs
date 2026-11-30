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

fn read(m: &GlobalSystemMediaTransportControlsSessionManager) -> Option<Playing> {
    let s = m.GetCurrentSession().ok()?;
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
    let mut last = None;
    loop {
        let now = Some(read(&m));
        if now != last {
            last = now.clone();
            done(now.flatten());
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Cmd::Refresh) => last = None,
            Ok(c) => {
                if let Ok(s) = m.GetCurrentSession() {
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
