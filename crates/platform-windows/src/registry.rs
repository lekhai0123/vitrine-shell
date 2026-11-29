//! Read-only registry access.
use crate::{from_wide, wide};
use windows::Win32::System::Registry::*;
pub use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER as HKCU, HKEY_LOCAL_MACHINE as HKLM};
use windows::core::{PCWSTR, PWSTR};

fn read(root: HKEY, key: &str, val: &str, flags: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (k, v) = (wide(key), wide(val));
    let (k, v) = (PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()));
    let mut size = 0u32;
    // SAFETY: buffer is sized by the first call; strings NUL-terminated.
    unsafe {
        RegGetValueW(root, k, v, flags, None, None, Some(&mut size)).ok().ok()?;
        let mut buf = vec![0u8; size as usize];
        RegGetValueW(root, k, v, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)).ok().ok()?;
        buf.truncate(size as usize);
        Some(buf)
    }
}

pub fn string(root: HKEY, key: &str, val: &str) -> Option<String> {
    let b = read(root, key, val, RRF_RT_REG_SZ)?;
    let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Some(from_wide(&w))
}

pub fn dword(root: HKEY, key: &str, val: &str) -> Option<u32> {
    let b = read(root, key, val, RRF_RT_REG_DWORD)?;
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

pub fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let k = wide(key);
    let mut out = vec![];
    // SAFETY: key closed below; name buffer length passed.
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(k.as_ptr()), None, KEY_READ, &mut h).is_err() {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut n = 256u32;
            if RegEnumKeyExW(h, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                break;
            }
            out.push(from_wide(&name[..n as usize]));
        }
        let _ = RegCloseKey(h);
    }
    out
}
