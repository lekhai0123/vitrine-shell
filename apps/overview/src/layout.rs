//! Arranges windows of different shapes in rows. Pure arithmetic.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Targets for `sizes` inside an area, in order. Windows are never enlarged. `gap` separates cells and
/// `label` is kept free below each.
pub fn arrange(sizes: &[(f32, f32)], w: f32, h: f32, gap: f32, label: f32) -> Vec<Rect> {
    let n = sizes.len();
    let mut best: (f32, Vec<Rect>) = (0.0, vec![]);
    for rows in 1..=n {
        let cols = n.div_ceil(rows);
        // Windows per row, earlier rows take the remainder.
        let lines: Vec<&[(f32, f32)]> = sizes.chunks(cols).collect();
        let rh = (h - gap * (lines.len() + 1) as f32) / lines.len() as f32 - label;
        if rh <= 8.0 {
            continue;
        }
        // One scale for all keeps relative sizes honest.
        let mut k = 1.0f32;
        for l in &lines {
            let sum: f32 = l.iter().map(|s| s.0).sum();
            let tall = l.iter().map(|s| s.1).fold(1.0, f32::max);
            k = k.min((w - gap * (l.len() + 1) as f32) / sum.max(1.0)).min(rh / tall);
        }
        if k <= best.0 {
            continue;
        }
        let mut out = vec![];
        let total: f32 = lines.iter().map(|l| l.iter().map(|s| s.1).fold(1.0, f32::max) * k + label).sum::<f32>()
            + gap * (lines.len() - 1) as f32;
        let mut y = (h - total) / 2.0;
        for l in &lines {
            let tall = l.iter().map(|s| s.1).fold(1.0, f32::max) * k;
            let sum = l.iter().map(|s| s.0 * k).sum::<f32>() + gap * (l.len() - 1) as f32;
            let mut x = (w - sum) / 2.0;
            for s in *l {
                out.push(Rect { x, y: y + (tall - s.1 * k) / 2.0, w: s.0 * k, h: s.1 * k });
                x += s.0 * k + gap;
            }
            y += tall + label + gap;
        }
        best = (k, out);
    }
    best.1
}

/// Neighbour of `from` in a direction, by centre distance.
pub fn neighbour(r: &[Rect], from: usize, dx: i32, dy: i32) -> usize {
    let c = |r: &Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let Some(a) = r.get(from).map(c) else { return 0 };
    let cost = |b: (f32, f32)| {
        let (x, y) = (b.0 - a.0, b.1 - a.1);
        let (along, across) = if dx != 0 { (x * dx as f32, y) } else { (y * dy as f32, x) };
        (along > 1.0).then(|| along + 2.0 * across.abs())
    };
    (0..r.len())
        .filter(|i| *i != from)
        .filter_map(|i| cost(c(&r[i])).map(|k| (k, i)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(from, |x| x.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_and_disjoint() {
        for n in 1..40 {
            let s: Vec<(f32, f32)> =
                (0..n).map(|i| (300.0 + (i * 137 % 900) as f32, 200.0 + (i * 91 % 700) as f32)).collect();
            let r = arrange(&s, 1800.0, 900.0, 24.0, 26.0);
            assert_eq!(r.len(), n);
            for (i, a) in r.iter().enumerate() {
                assert!(a.x >= 0.0 && a.y >= 0.0 && a.x + a.w <= 1800.1 && a.y + a.h + 26.0 <= 900.1, "{n}: {a:?}");
                assert!((a.w / a.h - s[i].0 / s[i].1).abs() < 0.01);
                assert!(a.w <= s[i].0 + 0.1);
                for b in &r[i + 1..] {
                    let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                    assert!(apart, "{n}: {a:?} {b:?}");
                }
            }
        }
        assert!(arrange(&[], 100.0, 100.0, 1.0, 1.0).is_empty());
    }
    #[test]
    fn arrows() {
        let s = vec![(400.0, 300.0); 4];
        let r = arrange(&s, 1000.0, 800.0, 20.0, 20.0);
        assert_eq!(neighbour(&r, 0, 1, 0), 1);
        assert_eq!(neighbour(&r, 0, 0, 1), 2);
        assert_eq!(neighbour(&r, 3, -1, 0), 2);
        assert_eq!(neighbour(&r, 0, -1, 0), 0);
    }
}
