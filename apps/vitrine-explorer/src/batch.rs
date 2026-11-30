//! Names for renaming several items at once. Pure.
//!
//! `old=>new` replaces text in the stem; otherwise the pattern becomes the new stem, where a run of `#` is
//! a counter padded to its length and `*` is the old stem. Extensions are kept.
use std::collections::HashSet;

/// (stem, extension with dot); directories have no extension.
fn split(name: &str, dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && !dir => name.split_at(i),
        _ => (name, ""),
    }
}

/// New name per item, in order.
pub fn names(items: &[(String, bool)], pattern: &str) -> Vec<String> {
    let p = pattern.trim();
    items
        .iter()
        .enumerate()
        .map(|(i, (name, dir))| {
            let (stem, ext) = split(name, *dir);
            let new = match pattern.split_once("=>") {
                Some((a, b)) if !a.is_empty() => stem.replace(a, b),
                Some(_) => stem.to_string(),
                None if p.is_empty() => stem.to_string(),
                None => fill(p, stem, i + 1, items.len()),
            };
            format!("{}{ext}", new.trim())
        })
        .collect()
}

fn fill(p: &str, stem: &str, n: usize, total: usize) -> String {
    let mut out = String::new();
    let mut counted = false;
    let mut c = p.chars().peekable();
    while let Some(x) = c.next() {
        match x {
            '#' => {
                let mut k = 1;
                while c.peek() == Some(&'#') {
                    c.next();
                    k += 1;
                }
                out += &format!("{n:0k$}");
                counted = true;
            }
            '*' => {
                out += stem;
                counted = true;
            }
            x => out.push(x),
        }
    }
    // Without a placeholder the names would collide.
    if !counted && total > 1 {
        out += &format!(" {n}");
    }
    out
}

/// Why these names cannot be used. `others` are the remaining names in the folder.
pub fn problem(new: &[String], others: &HashSet<String>) -> Option<String> {
    let mut seen = HashSet::new();
    for n in new {
        if let Some(e) = file_system::name_error(n) {
            return Some(ui::lang::t(e).into());
        }
        let k = n.to_lowercase();
        if others.contains(&k) {
            return Some(ui::lang::fill("“{}” already exists here", &[&n]));
        }
        if !seen.insert(k) {
            return Some(ui::lang::fill("“{}” would be used twice", &[&n]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn f(n: &[&str]) -> Vec<(String, bool)> {
        n.iter().map(|s| (s.to_string(), s.ends_with('/'))).map(|(s, d)| (s.trim_end_matches('/').into(), d)).collect()
    }

    #[test]
    fn patterns() {
        let i = f(&["a.txt", "b.tar.gz", ".hidden", "dir.x/"]);
        assert_eq!(names(&i, "Photo ##"), ["Photo 01.txt", "Photo 02.gz", "Photo 03", "Photo 04"]);
        assert_eq!(names(&i, "*-old"), ["a-old.txt", "b.tar-old.gz", ".hidden-old", "dir.x-old"]);
        assert_eq!(names(&i[..2], "x"), ["x 1.txt", "x 2.gz"]);
        assert_eq!(names(&i[..1], "x"), ["x.txt"]);
        assert_eq!(names(&i, ""), ["a.txt", "b.tar.gz", ".hidden", "dir.x"]);
    }
    #[test]
    fn replacement() {
        let i = f(&["IMG_1.jpg", "IMG_2.jpg"]);
        assert_eq!(names(&i, "IMG_=>Trip "), ["Trip 1.jpg", "Trip 2.jpg"]);
        assert_eq!(names(&i, "IMG_=>"), ["1.jpg", "2.jpg"]);
        assert_eq!(names(&i, "=>x"), ["IMG_1.jpg", "IMG_2.jpg"]);
    }
    #[test]
    fn problems() {
        let others = HashSet::from(["c.txt".to_string()]);
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(problem(&v(&["a.txt", "b.txt"]), &others).is_none());
        assert!(problem(&v(&["C.TXT"]), &others).is_some());
        assert!(problem(&v(&["a", "A"]), &others).is_some());
        assert!(problem(&v(&["a:b"]), &others).is_some());
    }
}
