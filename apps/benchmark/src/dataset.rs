//! Deterministic synthetic datasets. All writes stay below the given root, which carries a marker file.
use crate::stats::Rng;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

const MARKER: &str = ".vitrine-bench-root";

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub seed: u64,
    pub kind: String,
    pub requested: usize,
    /// Direct children of the dataset directory.
    pub top_level_entries: usize,
    pub total_bytes: u64,
    /// FNV-1a 64 over names and contents, in generation order.
    pub fnv1a64: String,
    pub note: String,
}

pub struct Fnv(pub u64);
impl Fnv {
    pub fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    pub fn add(&mut self, b: &[u8]) {
        for x in b {
            self.0 = (self.0 ^ *x as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
}

const WORDS: [&str; 12] = [
    "report",
    "invoice",
    "holiday",
    "project",
    "Báo cáo",
    "Hóa đơn",
    "Đồ án",
    "Nguyễn",
    "資料",
    "Пример",
    "design",
    "archive",
];

pub fn ensure_root(root: &Path) -> io::Result<()> {
    std::fs::create_dir_all(root)?;
    std::fs::write(root.join(MARKER), b"safe to delete: created by the benchmark tool")
}

/// Removes a dataset root only when it carries our marker.
pub fn clean(root: &Path) -> io::Result<bool> {
    if !root.join(MARKER).exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(root)?;
    Ok(true)
}

fn bmp(r: &mut Rng) -> Vec<u8> {
    const N: u32 = 32;
    let size = 54 + N * N * 3;
    let mut v = Vec::with_capacity(size as usize);
    v.extend(b"BM");
    v.extend(size.to_le_bytes());
    v.extend([0; 4]);
    v.extend(54u32.to_le_bytes());
    v.extend(40u32.to_le_bytes());
    v.extend(N.to_le_bytes());
    v.extend(N.to_le_bytes());
    v.extend(1u16.to_le_bytes());
    v.extend(24u16.to_le_bytes());
    v.extend([0; 24]);
    let c = r.next().to_le_bytes();
    for i in 0..N * N {
        v.extend([c[0].wrapping_add(i as u8), c[1], c[2]]);
    }
    v
}

pub fn explorer(root: &Path, n: usize, seed: u64) -> io::Result<(PathBuf, Manifest)> {
    let dir = root.join(format!("explorer-{n}"));
    let mf = root.join(format!("explorer-{n}.manifest.json"));
    if let Ok(m) =
        std::fs::read(&mf).map_err(|_| ()).and_then(|b| serde_json::from_slice::<Manifest>(&b).map_err(|_| ()))
        && m.seed == seed
        && std::fs::read_dir(&dir)?.count() == m.top_level_entries
    {
        return Ok((dir, m));
    }
    ensure_root(root)?;
    std::fs::create_dir_all(&dir)?;
    let (mut r, mut h, mut total) = (Rng(seed ^ n as u64), Fnv::new(), 0u64);
    for i in 0..n {
        let w = WORDS[r.below(WORDS.len())];
        if i % 50 == 49 {
            let name = format!("{w} folder {i:06}");
            let d = dir.join(&name).join("nested").join("deeper");
            std::fs::create_dir_all(&d)?;
            std::fs::write(d.join("leaf.txt"), b"leaf")?;
            h.add(name.as_bytes());
            continue;
        }
        let long = if i % 97 == 0 { "x".repeat(120) } else { String::new() };
        let (ext, body): (&str, Vec<u8>) = match i % 10 {
            0 | 1 => ("bmp", bmp(&mut r)),
            2 => ("log", vec![]),
            3 => ("mp4", r.next().to_le_bytes().repeat(16)),
            4 => ("rtf", format!("{{\\rtf1 {w} {i}}}").into_bytes()),
            5 => ("csv", format!("id,value\n{i},{}\n", r.next()).into_bytes()),
            _ => ("txt", format!("{w} {} ", r.next()).repeat(1 + r.below(20)).into_bytes()),
        };
        let body = if n >= 1000 && i == 6 { vec![0xA5; 64 << 20] } else { body };
        let name = format!("{w}{long} {i:06}.{ext}");
        h.add(name.as_bytes());
        h.add(&body);
        total += body.len() as u64;
        std::fs::write(dir.join(&name), &body)?;
    }
    let m = Manifest {
        seed,
        kind: "explorer".into(),
        requested: n,
        top_level_entries: n,
        total_bytes: total,
        fnv1a64: format!("{:016x}", h.0),
        note: "bmp are valid 32x32 images; mp4 carry random bytes (not decodable) and only exercise type/icon handling"
            .into(),
    };
    std::fs::write(mf, serde_json::to_vec_pretty(&m)?)?;
    Ok((dir, m))
}

/// Names are generated in memory first so ground truth never depends on any search backend.
pub fn search_names(n: usize, seed: u64) -> Vec<String> {
    let mut r = Rng(seed ^ 0x5EA2C4);
    (0..n).map(|i| format!("vtrb {} {} {i:07}.txt", WORDS[r.below(WORDS.len())], WORDS[r.below(WORDS.len())])).collect()
}

pub fn search(root: &Path, n: usize, seed: u64) -> io::Result<(PathBuf, Vec<String>)> {
    let names = search_names(n, seed);
    let dir = root.join(format!("search-{n}"));
    ensure_root(root)?;
    std::fs::create_dir_all(&dir)?;
    for c in 0..n.div_ceil(1000) {
        std::fs::create_dir_all(dir.join(format!("d{c:04}")))?;
    }
    for (i, f) in names.iter().enumerate() {
        let p = dir.join(format!("d{:04}", i / 1000)).join(f);
        if !p.exists() {
            std::fs::write(p, b"")?;
        }
    }
    Ok((dir, names))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic() {
        assert_eq!(search_names(100, 1), search_names(100, 1));
        assert_ne!(search_names(100, 1), search_names(100, 2));
    }
    #[test]
    fn clean_refuses_unmarked_directories() {
        let d = std::env::temp_dir().join(format!("vitrine-clean-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(!clean(&d).unwrap());
        assert!(d.exists());
        ensure_root(&d).unwrap();
        assert!(clean(&d).unwrap());
        assert!(!d.exists());
    }
    #[test]
    fn explorer_counts() {
        let d = std::env::temp_dir().join(format!("vitrine-ds-{}", std::process::id()));
        let (p, m) = explorer(&d, 100, 3).unwrap();
        assert_eq!(std::fs::read_dir(p).unwrap().count(), 100);
        assert_eq!(m.top_level_entries, 100);
        assert!(clean(&d).unwrap());
    }
}
