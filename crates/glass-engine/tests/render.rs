//! GPU tests on a synthetic source. They fail (not skip) when no hardware device exists, so a
//! green run always means the GPU path really executed.
#[path = "../examples/common/mod.rs"]
mod common;
use common::render;
use theme::{DARK, LIGHT, Preset};

#[test]
fn alpha_is_correct_everywhere() {
    for p in Preset::ALL {
        let s = render(p.params(), &LIGHT).unwrap();
        assert!(s.px(s.w / 2, s.h / 2)[3] > 230, "{p:?} body must be nearly opaque");
        assert!(s.px(0, 0)[3] < 12, "{p:?} far corner must be transparent");
        for y in 0..s.h {
            for x in 0..s.w {
                let c = s.px(x, y);
                // Premultiplied invariant; one step of rounding slack.
                let max = c[3].saturating_add(1);
                assert!(c[0] <= max && c[1] <= max && c[2] <= max, "{p:?} {x},{y} {c:?}");
            }
        }
    }
}

#[test]
fn refraction_changes_the_rim_not_the_middle() {
    let mut off = Preset::Quality.params();
    off.refraction_px = 0.0;
    let (a, b) = (render(off, &LIGHT).unwrap(), render(Preset::Quality.params(), &LIGHT).unwrap());
    // Column through the colored stripes: vertical displacement near the top edge is visible there.
    let x = a.w / 2;
    let diff = |y0: u32, y1: u32| -> u32 {
        (y0..y1)
            .flat_map(|y| (0..3).map(move |k| (y, k)))
            .map(|(y, k)| a.px(x, y)[k].abs_diff(b.px(x, y)[k]) as u32)
            .sum()
    };
    let m = theme::metrics::SHADOW_MARGIN as u32;
    assert_eq!(diff(a.h / 2 - 10, a.h / 2 + 10), 0);
    assert!(diff(m + 2, m + 20) > 50, "rim difference {}", diff(m + 2, m + 20));
}

/// Text must reach WCAG AA against every body pixel of the hostile source.
#[test]
fn text_contrast_on_real_pixels() {
    for pal in [LIGHT, DARK] {
        for p in Preset::ALL {
            let s = render(p.params(), &pal).unwrap();
            let m = theme::metrics::SHADOW_MARGIN as u32 + 24;
            let mut worst = f32::MAX;
            for y in (m..s.h - m).step_by(3) {
                for x in (m..s.w - m).step_by(3) {
                    let c = s.px(x, y);
                    let a = c[3] as f32 / 255.0;
                    // Flat material lets the desktop through: take the worse of black and white behind.
                    for bg in [0.0, 1.0] {
                        let over = [c[2], c[1], c[0]].map(|v| v as f32 / 255.0 + bg * (1.0 - a));
                        worst = worst.min(theme::contrast(pal.text, over));
                    }
                }
            }
            assert!(worst >= 4.5, "{p:?} text {:?}: worst contrast {worst:.2}", pal.text);
        }
    }
}
