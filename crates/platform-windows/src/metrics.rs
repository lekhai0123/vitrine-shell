//! Process / system measurement. Unavailable values are `None` (never 0).
use crate::{Handle, from_wide, qpc, wide};
use serde::Serialize;
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::*;
use windows::core::PCWSTR;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ProcSample {
    pub t: f64,
    pub cpu_s: Option<f64>,
    pub working_set: Option<u64>,
    pub private_working_set: Option<u64>,
    pub private_bytes: Option<u64>,
    pub peak_working_set: Option<u64>,
    pub handles: Option<u32>,
    pub gdi: Option<u32>,
    pub user: Option<u32>,
    pub io_read: Option<u64>,
    pub io_write: Option<u64>,
}

fn ft(f: FILETIME) -> f64 {
    (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 / 1e7
}

pub fn sample_process(pid: u32) -> Option<ProcSample> {
    // SAFETY: handle checked; all out-structs are sized correctly.
    unsafe {
        // Full read access allows the private-WS walk; fall back for protected processes.
        let full = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid);
        let deep = full.is_ok();
        let h = Handle(full.or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)).ok()?);
        let mut s = ProcSample { t: qpc(), ..Default::default() };
        let (mut c, mut e, mut k, mut u) = Default::default();
        if GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u).is_ok() {
            s.cpu_s = Some(ft(k) + ft(u));
        }
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(h.0, (&raw mut m).cast(), cb).is_ok() {
            s.working_set = Some(m.WorkingSetSize as u64);
            s.private_bytes = Some(m.PrivateUsage as u64);
            s.peak_working_set = Some(m.PeakWorkingSetSize as u64);
        }
        if deep {
            s.private_working_set = private_ws(h.0, m.WorkingSetSize);
            s.gdi = Some(GetGuiResources(h.0, GR_GDIOBJECTS));
            s.user = Some(GetGuiResources(h.0, GR_USEROBJECTS));
        }
        let mut n = 0;
        if GetProcessHandleCount(h.0, &mut n).is_ok() {
            s.handles = Some(n);
        }
        let mut io = IO_COUNTERS::default();
        if GetProcessIoCounters(h.0, &mut io).is_ok() {
            s.io_read = Some(io.ReadTransferCount);
            s.io_write = Some(io.WriteTransferCount);
        }
        Some(s)
    }
}

/// Private working set = resident pages whose PSAPI "Shared" bit (bit 8) is clear.
unsafe fn private_ws(h: HANDLE, ws: usize) -> Option<u64> {
    let mut n = ws / 4096 * 5 / 4 + 4096;
    for _ in 0..3 {
        let mut buf = vec![0usize; n + 1];
        // SAFETY: byte length matches the allocation.
        let ok = unsafe { QueryWorkingSet(h, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32).is_ok() };
        if ok {
            let count = buf[0].min(n);
            return Some(buf[1..=count].iter().filter(|p| *p & 0x100 == 0).count() as u64 * 4096);
        }
        n = buf[0] * 5 / 4 + 4096;
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub threads: u32,
}

pub fn processes() -> Vec<ProcInfo> {
    let mut out = vec![];
    // SAFETY: toolhelp iteration with dwSize set.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let snap = Handle(snap);
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap.0, &mut e).is_ok();
        while ok {
            out.push(ProcInfo { pid: e.th32ProcessID, name: from_wide(&e.szExeFile), threads: e.cntThreads });
            ok = Process32NextW(snap.0, &mut e).is_ok();
        }
    }
    out
}

/// Cumulative (idle, total) system CPU seconds summed over logical processors.
pub fn system_times() -> Option<(f64, f64)> {
    let (mut i, mut k, mut u) = Default::default();
    // SAFETY: valid out pointers.
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).ok()? };
    Some((ft(i), ft(k) + ft(u)))
}

/// PDH query; counter paths use the locale-independent English names.
pub struct Pdh {
    q: PDH_HQUERY,
    counters: Vec<(String, PDH_HCOUNTER)>,
}
impl Pdh {
    pub fn new(paths: &[&str]) -> Result<Self, String> {
        // SAFETY: query closed on drop.
        unsafe {
            let mut q = PDH_HQUERY::default();
            let r = PdhOpenQueryW(PCWSTR::null(), 0, &mut q);
            if r != 0 {
                return Err(format!("PdhOpenQuery 0x{r:08X}"));
            }
            let mut me = Self { q, counters: vec![] };
            for p in paths {
                let w = wide(p);
                let mut c = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(me.q, PCWSTR(w.as_ptr()), 0, &mut c) == 0 {
                    me.counters.push((p.to_string(), c));
                }
            }
            PdhCollectQueryData(me.q);
            if me.counters.is_empty() { Err("no counters available".into()) } else { Ok(me) }
        }
    }
    pub fn collect(&self) -> bool {
        // SAFETY: live query.
        unsafe { PdhCollectQueryData(self.q) == 0 }
    }
    /// Every (instance, value) for a path given to `new`. `None` = counter unavailable.
    pub fn values(&self, path: &str) -> Option<Vec<(String, f64)>> {
        let c = self.counters.iter().find(|c| c.0 == path)?.1;
        // SAFETY: two-call sizing pattern; name pointers point inside `buf`.
        unsafe {
            let (mut sz, mut n) = (0u32, 0u32);
            let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000 /* PDH_FMT_NOCAP100 */);
            PdhGetFormattedCounterArrayW(c, fmt, &mut sz, &mut n, None);
            if sz == 0 {
                return None;
            }
            let mut buf = vec![0u64; sz as usize / 8 + 1];
            let p = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, fmt, &mut sz, &mut n, Some(p)) != 0 {
                return None;
            }
            Some(
                std::slice::from_raw_parts(p, n as usize)
                    .iter()
                    .filter(|i| i.FmtValue.CStatus <= 1)
                    .map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue))
                    .collect(),
            )
        }
    }
}
impl Drop for Pdh {
    fn drop(&mut self) {
        // SAFETY: owned query.
        unsafe {
            PdhCloseQuery(self.q);
        }
    }
}
