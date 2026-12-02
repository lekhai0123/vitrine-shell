//! Shell actions and icons, all off the UI thread.
use platform_windows::ComApartment;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, Result, w};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Open,
    Reveal,
    Properties,
    /// Windows asks for consent.
    Admin,
    /// The program behind an entry of the apps folder, shown in its folder.
    Location,
}

/// Open and Reveal run on a short-lived thread (handlers may block); the property sheet needs the
/// caller's message loop.
pub fn run(action: Action, target: String) {
    if action == Action::Properties {
        exec(&HSTRING::from(target), w!("properties"));
        return;
    }
    let _ = std::thread::Builder::new().name("shell-action".into()).spawn(move || {
        let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
        let mut t = HSTRING::from(target);
        match action {
            Action::Open => return exec(&t, PCWSTR::null()),
            Action::Admin => return exec(&t, w!("runas")),
            Action::Location => match program(&t) {
                Some(p) => t = HSTRING::from(p),
                None => return,
            },
            _ => {}
        }
        // SAFETY: PIDL freed.
        unsafe {
            let id = ILCreateFromPathW(&t);
            if !id.is_null() {
                let _ = SHOpenFolderAndSelectItems(id, None, 0);
                ILFree(Some(id));
            }
        }
    });
}

/// Program an entry of the apps folder starts, if it is a file.
pub fn program_of(target: &str) -> Option<String> {
    let p = program(&HSTRING::from(target))?;
    std::path::Path::new(&p).is_file().then_some(p)
}

/// File an entry of the apps folder starts.
fn program(t: &HSTRING) -> Option<String> {
    // SAFETY: COM on this thread; shell strings freed once.
    unsafe {
        let i: IShellItem2 = SHCreateItemFromParsingName(t, None).ok()?;
        // System.Link.TargetParsingPath
        let key = windows::Win32::Foundation::PROPERTYKEY {
            fmtid: windows::core::GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25),
            pid: 2,
        };
        let p = i.GetString(&key).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0.cast()));
        s.filter(|s| !s.is_empty())
    }
}

fn exec(t: &HSTRING, verb: PCWSTR) {
    let props = !verb.is_null();
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: if props { SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC } else { SEE_MASK_NOASYNC },
        lpVerb: verb,
        lpFile: PCWSTR(t.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: strings outlive the call; failures are reported to the user by the shell itself.
    unsafe {
        let _ = ShellExecuteExW(&mut i);
    }
}

pub struct Icon {
    pub target: String,
    pub size: u32,
    /// Premultiplied BGRA, top-down.
    pub px: Vec<u8>,
}

/// Bounded request queue; overflow drops requests (the icon is asked for again on the next paint).
pub struct Icons(SyncSender<String>);
impl Icons {
    pub fn start(size: i32, done: impl Fn(Icon) + Send + 'static) -> Self {
        let (tx, rx): (SyncSender<String>, Receiver<String>) = sync_channel(64);
        let _ = std::thread::Builder::new().name("icons".into()).spawn(move || {
            let Ok(_com) = ComApartment::new(COINIT_APARTMENTTHREADED) else { return };
            for target in rx {
                if let Ok((px, size)) = load(&target, size) {
                    done(Icon { target, size, px });
                }
            }
        });
        Self(tx)
    }
    /// Returns whether the request was queued.
    pub fn request(&self, target: &str) -> bool {
        self.0.try_send(target.into()).is_ok()
    }
}

fn load(target: &str, size: i32) -> Result<(Vec<u8>, u32)> {
    // SAFETY: bitmap and DC released; buffer sized from the header.
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(target), None)?;
        let bmp = f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_SCALEUP)?;
        let mut bm = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&raw mut bm).cast()));
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let n = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(bmp.into());
        if n == 0 || w != h {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        let (px4, _) = px.as_chunks_mut::<4>();
        // Legacy icons carry no alpha channel at all.
        if px4.iter().all(|p| p[3] == 0) {
            px4.iter_mut().for_each(|p| p[3] = 255);
        }
        // Premultiply only straight-alpha data; a channel above alpha proves it is straight.
        if px4.iter().any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
            for p in px4.iter_mut() {
                for k in 0..3 {
                    p[k] = (p[k] as u16 * p[3] as u16 / 255) as u8;
                }
            }
        }
        Ok((px, w as u32))
    }
}
