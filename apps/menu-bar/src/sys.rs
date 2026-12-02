//! Volume, network, battery and load. Everything except the optional load meter is event driven.
use platform_windows::metrics::system_times;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IF_OPER_STATUS;
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{GUID, PCWSTR, Result, implement};

#[derive(Clone, Copy)]
pub struct Wake(pub isize, pub u32);
impl Wake {
    fn post(self, w: usize) {
        // SAFETY: posting to a dead window only fails.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), self.1, WPARAM(w), LPARAM(0));
        }
    }
}
/// wparam values of the wake message.
pub const VOLUME: usize = 1;
pub const DEVICE: usize = 2;
pub const NETWORK: usize = 3;
/// A microphone was plugged in or out, or another one became the default.
pub const MIC: usize = 4;

#[implement(IAudioEndpointVolumeCallback)]
struct OnVolume(Wake);
impl IAudioEndpointVolumeCallback_Impl for OnVolume_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        self.0.post(VOLUME);
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct OnDevice(Wake);
impl IMMNotificationClient_Impl for OnDevice_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        // Any endpoint; the flyout simply opens the default microphone again.
        self.0.post(MIC);
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia {
            self.0.post(DEVICE);
        }
        if flow == eCapture && role == eConsole {
            self.0.post(MIC);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

pub struct Audio {
    en: IMMDeviceEnumerator,
    dev: IMMNotificationClient,
    vol: Option<(IAudioEndpointVolume, IAudioEndpointVolumeCallback)>,
    wake: Wake,
}

impl Audio {
    pub fn new(wake: Wake) -> Result<Self> {
        // SAFETY: COM on the UI thread; callbacks unregistered on drop.
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let dev: IMMNotificationClient = OnDevice(wake).into();
            en.RegisterEndpointNotificationCallback(&dev)?;
            let mut a = Self { en, dev, vol: None, wake };
            a.attach();
            Ok(a)
        }
    }
    /// Follows the current default output; none is a valid state.
    pub fn attach(&mut self) {
        self.detach();
        // SAFETY: as above.
        unsafe {
            let v = (|| -> Result<_> {
                let d = self.en.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
                let v: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None)?;
                let cb: IAudioEndpointVolumeCallback = OnVolume(self.wake).into();
                v.RegisterControlChangeNotify(&cb)?;
                Ok((v, cb))
            })();
            self.vol = v.ok();
        }
    }
    fn detach(&mut self) {
        if let Some((v, cb)) = self.vol.take() {
            // SAFETY: registered above.
            unsafe {
                let _ = v.UnregisterControlChangeNotify(&cb);
            }
        }
    }
    /// (level 0..=1, muted)
    pub fn get(&self) -> Option<(f32, bool)> {
        let (v, _) = self.vol.as_ref()?;
        // SAFETY: live endpoint.
        unsafe { Some((v.GetMasterVolumeLevelScalar().ok()?, v.GetMute().ok()?.as_bool())) }
    }
    pub fn set(&self, level: f32) {
        if let Some((v, _)) = &self.vol {
            // SAFETY: live endpoint.
            unsafe {
                let _ = v.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), &GUID::zeroed());
                let _ = v.SetMute(false, &GUID::zeroed());
            }
        }
    }
    pub fn toggle_mute(&self) {
        if let (Some((v, _)), Some((_, m))) = (&self.vol, self.get()) {
            // SAFETY: live endpoint.
            unsafe {
                let _ = v.SetMute(!m, &GUID::zeroed());
            }
        }
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.detach();
        // SAFETY: registered in new().
        unsafe {
            let _ = self.en.UnregisterEndpointNotificationCallback(&self.dev);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Net {
    #[default]
    Offline,
    Wired,
    Wireless,
}

/// Interface that would carry traffic to the Internet; no packet is sent.
pub fn network() -> Net {
    let mut i = 0;
    let mut r = MIB_IF_ROW2::default();
    // 8.8.8.8 in network order; only the local routing table is consulted.
    // SAFETY: out pointers.
    unsafe {
        if GetBestInterface(0x0808_0808, &mut i) != 0 {
            return Net::Offline;
        }
        r.InterfaceIndex = i;
        if GetIfEntry2(&mut r).is_err() || r.OperStatus != IF_OPER_STATUS(1) {
            return Net::Offline;
        }
    }
    if r.Type == IF_TYPE_IEEE80211 { Net::Wireless } else { Net::Wired }
}

unsafe extern "system" fn on_net(
    ctx: *const core::ffi::c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: context is the leaked box below, valid until the subscription ends.
    unsafe { (*(ctx as *const Wake)).post(NETWORK) };
}

pub struct NetWatch(HANDLE, *mut Wake);
impl NetWatch {
    pub fn new(w: Wake) -> Option<Self> {
        let ctx = Box::into_raw(Box::new(w));
        let mut h = HANDLE::default();
        // SAFETY: context outlives the subscription (freed in Drop after cancellation).
        let ok = unsafe { NotifyIpInterfaceChange(AF_UNSPEC, Some(on_net), Some(ctx as _), false, &mut h) };
        if ok.is_err() {
            // SAFETY: never shared.
            drop(unsafe { Box::from_raw(ctx) });
            return None;
        }
        Some(Self(h, ctx))
    }
}
impl Drop for NetWatch {
    fn drop(&mut self) {
        // SAFETY: CancelMibChangeNotify2 waits for running callbacks before returning.
        unsafe {
            let _ = CancelMibChangeNotify2(self.0);
            drop(Box::from_raw(self.1));
        }
    }
}

/// (percent, charging); `None` on desktops.
pub fn battery() -> Option<(u8, bool)> {
    let mut p = SYSTEM_POWER_STATUS::default();
    // SAFETY: out pointer.
    unsafe { GetSystemPowerStatus(&mut p).ok()? };
    (p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100).then_some((p.BatteryLifePercent, p.ACLineStatus == 1))
}

#[derive(Default)]
pub struct Load(Option<(f64, f64)>);
impl Load {
    /// (CPU %, memory %) since the previous call.
    pub fn sample(&mut self) -> Option<(u32, u32)> {
        let now = system_times()?;
        let old = self.0.replace(now)?;
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: sized struct.
        unsafe { GlobalMemoryStatusEx(&mut m).ok()? };
        let cpu = (1.0 - (now.0 - old.0) / (now.1 - old.1).max(1e-6)) * 100.0;
        Some((cpu.clamp(0.0, 100.0).round() as u32, m.dwMemoryLoad))
    }
}

/// Default microphone, if any.
pub struct Mic(IAudioEndpointVolume);
impl Mic {
    pub fn open() -> Option<Self> {
        // SAFETY: COM on the UI thread.
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let d = en.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?;
            Some(Self(d.Activate(CLSCTX_ALL, None).ok()?))
        }
    }
    pub fn muted(&self) -> bool {
        // SAFETY: live endpoint.
        unsafe { self.0.GetMute().is_ok_and(|m| m.as_bool()) }
    }
    pub fn toggle(&self) {
        // SAFETY: live endpoint.
        unsafe {
            let _ = self.0.SetMute(!self.muted(), &GUID::zeroed());
        }
    }
}

/// Volume of one application on the default output: all its sessions together (a browser has several).
pub struct Session {
    pub name: String,
    /// Stable while the list is rebuilt: derived from the name.
    pub id: u64,
    vols: Vec<ISimpleAudioVolume>,
    meters: Vec<IAudioMeterInformation>,
}
impl Session {
    pub fn get(&self) -> (f32, bool) {
        let Some(v) = self.vols.first() else { return (0.0, false) };
        // SAFETY: live session object; a dead one only fails.
        unsafe { (v.GetMasterVolume().unwrap_or(0.0), v.GetMute().is_ok_and(|m| m.as_bool())) }
    }
    pub fn set(&self, v: f32) {
        for s in &self.vols {
            // SAFETY: as above.
            unsafe {
                let _ = s.SetMasterVolume(v.clamp(0.0, 1.0), &GUID::zeroed());
                let _ = s.SetMute(false, &GUID::zeroed());
            }
        }
    }
    pub fn toggle_mute(&self) {
        let m = !self.get().1;
        for s in &self.vols {
            // SAFETY: as above.
            unsafe {
                let _ = s.SetMute(m, &GUID::zeroed());
            }
        }
    }
    /// Whether something can be heard right now. A session stays "active" for a while after the sound stopped.
    pub fn audible(&self) -> bool {
        // SAFETY: as above.
        self.meters.iter().any(|m| unsafe { m.GetPeakValue() }.is_ok_and(|p| p > 0.0005))
    }
}

pub fn id_of(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Applications currently playing sound, at most `max`.
pub fn sessions(max: usize) -> Vec<Session> {
    use windows::core::Interface;
    let mut out: Vec<Session> = vec![];
    // SAFETY: COM on the UI thread.
    unsafe {
        let _ = (|| -> Result<()> {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let d = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let m: IAudioSessionManager2 = d.Activate(CLSCTX_ALL, None)?;
            let list = m.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                let c: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
                // S_OK means "yes, the system sounds session".
                if c.GetState()? != AudioSessionStateActive || c.IsSystemSoundsSession().0 == 0 {
                    continue;
                }
                let name = crate::process_name(c.GetProcessId()?);
                if name.is_empty() {
                    continue;
                }
                let (v, m) = (c.cast()?, c.cast()?);
                let full = out.len() >= max;
                match out.iter_mut().find(|s| s.name == name) {
                    Some(s) => {
                        s.vols.push(v);
                        s.meters.push(m);
                    }
                    None if !full => out.push(Session { id: id_of(&name), name, vols: vec![v], meters: vec![m] }),
                    None => {}
                }
            }
            Ok(())
        })();
    }
    out
}

/// (used, total) bytes of the system drive.
pub fn disk() -> Option<(u64, u64)> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let d = platform_windows::wide(&format!("{}\\", std::env::var("SystemDrive").ok()?));
    let (mut total, mut free) = (0u64, 0u64);
    // SAFETY: NUL-terminated path, out pointers.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(d.as_ptr()), None, Some(&mut total), Some(&mut free)).ok()? };
    Some((total - free, total))
}
