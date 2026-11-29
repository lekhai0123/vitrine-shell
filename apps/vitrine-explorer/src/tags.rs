//! Colour tags. Stored by path in our own file; the tagged files themselves are never touched.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const COLORS: [(&str, [f32; 3]); 7] = [
    ("Red", [1.0, 0.27, 0.23]),
    ("Orange", [1.0, 0.62, 0.04]),
    ("Yellow", [1.0, 0.84, 0.04]),
    ("Green", [0.19, 0.82, 0.35]),
    ("Blue", [0.04, 0.52, 1.0]),
    ("Purple", [0.75, 0.35, 0.95]),
    ("Grey", [0.56, 0.56, 0.58]),
];

#[derive(Default)]
pub struct Tags(BTreeMap<String, u8>);

fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

fn file() -> PathBuf {
    ui::appearance::data_dir().join("tags.json")
}

impl Tags {
    pub fn load() -> Self {
        let m: BTreeMap<String, u8> =
            std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self(m.into_iter().filter(|x| (x.1 as usize) < COLORS.len()).collect())
    }
    pub fn save(&self) {
        let d = ui::appearance::data_dir();
        let _ = std::fs::create_dir_all(&d);
        let tmp = d.join("tags.tmp");
        if serde_json::to_vec_pretty(&self.0).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            let _ = std::fs::rename(tmp, file());
        }
    }
    pub fn get(&self, p: &Path) -> Option<usize> {
        // Most folders hold no tagged item at all.
        if self.0.is_empty() {
            return None;
        }
        self.0.get(&key(p)).map(|c| *c as usize)
    }
    /// `None` removes the tag.
    pub fn set(&mut self, p: &Path, c: Option<usize>) {
        match c {
            Some(c) if c < COLORS.len() => {
                self.0.insert(key(p), c as u8);
            }
            _ => {
                self.0.remove(&key(p));
            }
        }
    }
    /// A file or folder was renamed or moved: everything below it keeps its tag.
    pub fn moved(&mut self, from: &Path, to: &Path) -> bool {
        let (a, b) = (key(from), key(to));
        let below = format!("{a}\\");
        let hit: Vec<String> = self.0.keys().filter(|k| **k == a || k.starts_with(&below)).cloned().collect();
        for k in &hit {
            if let Some(c) = self.0.remove(k) {
                self.0.insert(format!("{b}{}", &k[a.len()..]), c);
            }
        }
        !hit.is_empty()
    }
    /// Colours in use.
    pub fn used(&self) -> Vec<usize> {
        (0..COLORS.len()).filter(|c| self.0.values().any(|v| *v as usize == *c)).collect()
    }
    /// Paths with a colour, by name.
    pub fn with(&self, c: usize) -> Vec<PathBuf> {
        self.0.iter().filter(|x| *x.1 as usize == c).map(|x| PathBuf::from(x.0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follow_moves() {
        let mut t = Tags::default();
        t.set(Path::new("C:\\a\\X.txt"), Some(1));
        t.set(Path::new("C:\\ab"), Some(2));
        assert_eq!(t.get(Path::new("c:\\A\\x.TXT")), Some(1));
        assert!(t.moved(Path::new("C:\\a"), Path::new("D:\\New")));
        assert_eq!(t.get(Path::new("D:\\new\\x.txt")), Some(1));
        assert_eq!(t.get(Path::new("C:\\ab")), Some(2));
        assert!(!t.moved(Path::new("C:\\nothing"), Path::new("C:\\x")));
        assert_eq!(t.used(), [1, 2]);
        t.set(Path::new("C:\\ab"), None);
        t.set(Path::new("C:\\q"), Some(99));
        assert_eq!(t.used(), [1]);
    }
}
