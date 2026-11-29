//! Dock geometry along its main axis. Pure arithmetic.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    /// Centre along the main axis, relative to the resting panel start.
    pub at: f32,
    pub size: f32,
}

pub const GAP: f32 = 8.0;
pub const PAD: f32 = 10.0;
pub const SEP: f32 = 12.0;

/// Width of each slot at rest; `None` is a separator.
fn rest_sizes(items: &[bool], base: f32) -> Vec<f32> {
    items.iter().map(|icon| if *icon { base } else { SEP }).collect()
}

pub fn rest_length(items: &[bool], base: f32) -> f32 {
    let s: f32 = rest_sizes(items, base).iter().sum();
    s + GAP * items.len().saturating_sub(1) as f32 + 2.0 * PAD
}

/// Cells and (start, length) of the panel. `cursor` is in resting coordinates, `amount` in 0..=1.
pub fn layout(items: &[bool], base: f32, zoom: f32, cursor: f32, amount: f32) -> (Vec<Cell>, f32, f32) {
    let rest = rest_sizes(items, base);
    let range = base * 2.6;
    let mut x = PAD;
    let mut sizes = vec![];
    for (w, icon) in rest.iter().zip(items) {
        let d = ((x + w / 2.0 - cursor) / range).clamp(-1.0, 1.0);
        let k = (d * std::f32::consts::FRAC_PI_2).cos().powi(2);
        sizes.push(if *icon { w * (1.0 + (zoom - 1.0) * k * amount) } else { *w });
        x += w + GAP;
    }
    let rl = rest_length(items, base);
    let len = sizes.iter().sum::<f32>() + GAP * items.len().saturating_sub(1) as f32 + 2.0 * PAD;
    // Grow around the cursor so the icon under it does not run away.
    let f = (cursor / rl).clamp(0.0, 1.0);
    let start = -(len - rl) * f;
    let mut at = start + PAD;
    let cells = sizes
        .iter()
        .map(|s| {
            let c = Cell { at: at + s / 2.0, size: *s };
            at += s + GAP;
            c
        })
        .collect();
    (cells, start, len)
}

/// Longest the panel can get; bounds the window.
pub fn max_length(items: &[bool], base: f32, zoom: f32) -> f32 {
    let rl = rest_length(items, base);
    (0..=24).map(|i| layout(items, base, zoom, rl * i as f32 / 24.0, 1.0).2).fold(rl, f32::max)
}

/// Icon size that fits `room`, shrinking below the wanted size when there are many items.
pub fn fit(items: &[bool], base: f32, room: f32) -> f32 {
    let mut b = base;
    while b > 16.0 && rest_length(items, b) > room {
        b -= 1.0;
    }
    b
}

pub fn hit(cells: &[Cell], x: f32) -> Option<usize> {
    cells.iter().position(|c| (x - c.at).abs() <= c.size / 2.0 + GAP / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    const I: [bool; 7] = [true, true, true, false, true, true, true];

    #[test]
    fn rest_matches_length() {
        let (c, s, l) = layout(&I, 50.0, 1.6, 100.0, 0.0);
        assert_eq!((s, l), (0.0, rest_length(&I, 50.0)));
        assert!(c.iter().zip(I).all(|(c, i)| c.size == if i { 50.0 } else { SEP }));
        assert_eq!(c[0].at, PAD + 25.0);
    }
    #[test]
    fn cells_never_overlap_and_stay_inside() {
        let rl = rest_length(&I, 50.0);
        let max = max_length(&I, 50.0, 2.0);
        for k in 0..=100 {
            let (c, s, l) = layout(&I, 50.0, 2.0, rl * k as f32 / 100.0, 1.0);
            assert!(l <= max + 1.0);
            for w in c.windows(2) {
                let gap = (w[1].at - w[1].size / 2.0) - (w[0].at + w[0].size / 2.0);
                assert!((gap - GAP).abs() < 0.01);
            }
            assert!(c[0].at - c[0].size / 2.0 >= s + PAD - 0.01);
            let last = c[c.len() - 1];
            assert!(last.at + last.size / 2.0 <= s + l - PAD + 0.01);
        }
    }
    #[test]
    fn pointed_icon_is_largest_and_stays_under_the_cursor() {
        for (i, icon) in I.iter().enumerate() {
            if !icon {
                continue;
            }
            let (r, ..) = layout(&I, 50.0, 1.8, 0.0, 0.0);
            let (c, ..) = layout(&I, 50.0, 1.8, r[i].at, 1.0);
            assert_eq!(hit(&c, r[i].at), Some(i), "item {i}");
            assert!(c.iter().all(|x| x.size <= c[i].size + 0.01));
        }
    }
    #[test]
    fn many_items_shrink() {
        let many = vec![true; 60];
        let b = fit(&many, 52.0, 1800.0);
        assert!(b < 52.0 && rest_length(&many, b) <= 1800.0);
        assert_eq!(fit(&I, 52.0, 1800.0), 52.0);
        assert_eq!(hit(&[], 5.0), None);
    }
}
