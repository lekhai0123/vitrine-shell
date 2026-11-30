//! Brings app icons of every age to one size: small ones get a tile, square ones rounded corners, shaped ones fill
//! the same box. Works on premultiplied BGRA, top-down, n by n.

/// Share of the box an icon fills.
const FILL: f32 = 0.94;
const RADIUS: f32 = 0.225;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// Too small for its box: the shell centred it in an empty frame.
    Small,
    /// Opaque from edge to edge.
    Square,
    Free,
}

/// Bounds of what is really visible: left, top, width, height.
fn bounds(px: &[u8], n: usize) -> Option<(usize, usize, usize, usize)> {
    let (mut l, mut t, mut r, mut b) = (n, n, 0, 0);
    for y in 0..n {
        for x in 0..n {
            if px[(y * n + x) * 4 + 3] > 60 {
                (l, t, r, b) = (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1));
            }
        }
    }
    (r > l && b > t).then(|| (l, t, r - l, b - t))
}

pub fn shape(px: &[u8], n: usize) -> Shape {
    let Some((.., w, h)) = bounds(px, n) else { return Shape::Free };
    if (w.max(h) as f32) < 0.66 * n as f32 {
        return Shape::Small;
    }
    let (l, t, w, h) = bounds(px, n).unwrap_or((0, 0, n, n));
    let a = |x: usize, y: usize| px[(y * n + x) * 4 + 3] > 230;
    let i = n / 32;
    let corners = [(l + i, t + i), (l + w - 1 - i, t + i), (l + i, t + h - 1 - i), (l + w - 1 - i, t + h - 1 - i)];
    let square = w.abs_diff(h) * 12 < n && corners.iter().all(|c| a(c.0, c.1));
    if square { Shape::Square } else { Shape::Free }
}

/// Bilinear sample at source coordinates.
fn sample(px: &[u8], n: usize, x: f32, y: f32) -> [f32; 4] {
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x >= n as i32 || y >= n as i32 {
            return [0.0; 4];
        }
        let k = (y as usize * n + x as usize) * 4;
        [px[k] as f32, px[k + 1] as f32, px[k + 2] as f32, px[k + 3] as f32]
    };
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as i32, y0 as i32);
    let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
    std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
}

/// Coverage of a rounded square of side `s` centred in n by n.
fn cover(x: f32, y: f32, n: f32, s: f32) -> f32 {
    let r = s * RADIUS;
    let (dx, dy) = ((x - n / 2.0).abs() - (s / 2.0 - r), (y - n / 2.0).abs() - (s / 2.0 - r));
    let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

/// Whether the visible part is so light that a white tile would swallow it.
fn pale(px: &[u8]) -> bool {
    let (v, _) = px.as_chunks::<4>();
    let (mut sum, mut w) = (0.0f32, 0.0f32);
    for p in v.iter().filter(|p| p[3] > 60) {
        // Premultiplied: the colour itself is value / alpha.
        let a = p[3] as f32;
        sum += (0.11 * p[0] as f32 + 0.59 * p[1] as f32 + 0.30 * p[2] as f32).min(a) / a * a;
        w += a;
    }
    w > 0.0 && sum / w > 0.82
}

pub fn even(px: &[u8], n: usize) -> Vec<u8> {
    let Some((l, t, w, h)) = bounds(px, n) else { return px.to_vec() };
    let kind = shape(px, n);
    let side = w.max(h) as f32;
    let nf = n as f32;
    let want = match kind {
        Shape::Small => nf * FILL * 0.62,
        _ => nf * FILL,
    };
    // Nothing is blown up beyond recognition.
    let k = (want / side).min(1.8);
    let (cx, cy) = (l as f32 + w as f32 / 2.0, t as f32 + h as f32 / 2.0);
    let tile = if pale(px) { [64.0, 58.0, 54.0, 255.0] } else { [252.0, 250.0, 250.0, 255.0] };
    let mut out = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (xf, yf) = (x as f32 + 0.5, y as f32 + 0.5);
            let (sx, sy) = ((xf - nf / 2.0) / k + cx, (yf - nf / 2.0) / k + cy);
            let inside = sx >= l as f32 - 0.5
                && sx <= (l + w) as f32 + 0.5
                && sy >= t as f32 - 0.5
                && sy <= (t + h) as f32 + 0.5;
            let mut c = if inside { sample(px, n, sx - 0.5, sy - 0.5) } else { [0.0; 4] };
            match kind {
                Shape::Free => {}
                Shape::Square => {
                    let m = cover(xf, yf, nf, side * k);
                    c = c.map(|v| v * m);
                }
                Shape::Small => {
                    let m = cover(xf, yf, nf, nf * FILL);
                    let rest = 1.0 - c[3] / 255.0;
                    c = std::array::from_fn(|i| (c[i] + tile[i] * rest) * m);
                }
            }
            let o = (y * n + x) * 4;
            for i in 0..4 {
                out[o + i] = c[i].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const N: usize = 96;
    fn picture(f: impl Fn(usize, usize) -> [u8; 4]) -> Vec<u8> {
        (0..N * N).flat_map(|i| f(i % N, i / N)).collect()
    }
    fn alpha(px: &[u8], x: usize, y: usize) -> u8 {
        px[(y * N + x) * 4 + 3]
    }

    #[test]
    fn kinds() {
        let small =
            picture(|x, y| if (26..70).contains(&x) && (31..65).contains(&y) { [0, 0, 0, 255] } else { [0; 4] });
        let full = picture(|_, _| [200, 60, 60, 255]);
        let round = picture(|x, y| {
            let d = (x as f32 - 48.0).hypot(y as f32 - 48.0);
            if d < 47.0 { [60, 60, 200, 255] } else { [0; 4] }
        });
        assert_eq!(shape(&small, N), Shape::Small);
        assert_eq!(shape(&full, N), Shape::Square);
        assert_eq!(shape(&round, N), Shape::Free);
        // A faint frame around a small icon does not count.
        let framed = picture(|x, y| match (small[(y * N + x) * 4 + 3], x == 0 || y == 0) {
            (255, _) => [0, 0, 0, 255],
            (_, true) => [20, 20, 20, 40],
            _ => [0; 4],
        });
        assert_eq!(shape(&framed, N), Shape::Small);
    }

    #[test]
    fn same_outline() {
        let small =
            picture(|x, y| if (26..70).contains(&x) && (31..65).contains(&y) { [0, 0, 0, 255] } else { [0; 4] });
        let full = picture(|_, _| [200, 60, 60, 255]);
        for p in [even(&small, N), even(&full, N)] {
            assert_eq!(alpha(&p, 48, 5), 255);
            assert_eq!(alpha(&p, 4, 4), 0, "corners are round");
            assert_eq!(alpha(&p, 48, 0), 0, "a little air around");
            // Premultiplied stays valid.
            let (v, _) = p.as_chunks::<4>();
            assert!(v.iter().all(|c| c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3]));
        }
        assert_eq!(even(&vec![0; N * N * 4], N), vec![0; N * N * 4]);
    }

    #[test]
    fn pale_icons_get_a_dark_tile() {
        let white = picture(|x, y| if (30..66).contains(&x) && (30..66).contains(&y) { [255; 4] } else { [0; 4] });
        let p = even(&white, N);
        assert!(p[(8 * N + 48) * 4] < 100);
    }
}
