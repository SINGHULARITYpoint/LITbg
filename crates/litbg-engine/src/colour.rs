//! The taskbar's colour from the wallpaper: the main colour of one shrunken frame, made dark or
//! light enough for the taskbar's text, and an easy change from one colour to the next.

use std::time::Duration;

pub type Rgb = [u8; 3];

/// Windows' own text needs this much contrast to be easy to read (WCAG AA).
pub const CONTRAST: f32 = 4.5;
const HUES: usize = 12;

fn luminance(c: Rgb) -> f32 {
    let l = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * l(c[0]) + 0.7152 * l(c[1]) + 0.0722 * l(c[2])
}

/// WCAG contrast between two colours, from 1 to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// (hue from 0 to 1, colourfulness from 0 to 1)
fn hue(c: Rgb) -> (f32, f32) {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d < 1e-4 {
        return (0.0, 0.0);
    }
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, d)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

/// A frame that is almost all black, such as the start of a video that fades in.
pub fn is_black(pixels: &[Rgb]) -> bool {
    let sum: u64 = pixels.iter().flatten().map(|v| *v as u64).sum();
    sum < pixels.len() as u64 * 3 * 12
}

/// The colour that stands out in the picture, or a plain grey for a picture without colour.
/// `white_text` is what the taskbar writes with: white in Windows' dark mode, black in light mode.
pub fn main_colour(pixels: &[Rgb], white_text: bool) -> Option<Rgb> {
    if pixels.is_empty() {
        return None;
    }
    let mut weight = [0f32; HUES];
    let mut sums = [[0f32; 3]; HUES];
    let mut all = [0f32; 3];
    for &p in pixels {
        let (h, strength) = hue(p);
        let bin = ((h * HUES as f32 + 0.5) as usize) % HUES;
        // Squared, so that a vivid part counts for more than a large dull one.
        let w = strength * strength;
        weight[bin] += w;
        for i in 0..3 {
            sums[bin][i] += p[i] as f32 * w;
            all[i] += p[i] as f32;
        }
    }
    let best = (0..HUES).max_by(|a, b| weight[*a].total_cmp(&weight[*b]))?;
    let n = pixels.len() as f32;
    let colour = if weight.iter().sum::<f32>() / n < 0.002 {
        all.map(|v| (v / n) as u8)
    } else {
        sums[best].map(|v| (v / weight[best]) as u8)
    };
    Some(readable(colour, white_text))
}

/// Moves the colour towards black or white until the taskbar's text is readable on it.
fn readable(colour: Rgb, white_text: bool) -> Rgb {
    let (text, away) = if white_text { ([255; 3], [0; 3]) } else { ([0; 3], [255; 3]) };
    (0..=50).map(|i| mix(colour, away, i as f32 / 50.0)).find(|c| contrast(*c, text) >= CONTRAST).unwrap_or(away)
}

/// Takes the taskbar from one colour to the next.
#[derive(Clone, Copy, Debug)]
pub struct Ease {
    from: Rgb,
    to: Rgb,
    start: Duration,
}

const EASE: Duration = Duration::from_millis(600);

impl Ease {
    pub fn still(c: Rgb) -> Self {
        Self { from: c, to: c, start: Duration::ZERO }
    }

    pub fn at(&self, now: Duration) -> Rgb {
        let t = (now.saturating_sub(self.start).as_secs_f32() / EASE.as_secs_f32()).min(1.0);
        mix(self.from, self.to, t * t * (3.0 - 2.0 * t))
    }

    pub fn target(&self) -> Rgb {
        self.to
    }

    pub fn towards(&self, to: Rgb, now: Duration) -> Self {
        Self { from: self.at(now), to, start: now }
    }

    pub fn moving(&self, now: Duration) -> bool {
        self.from != self.to && now < self.start + EASE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgb = [255; 3];
    const BLACK: Rgb = [0; 3];

    fn picture(parts: &[(usize, Rgb)]) -> Vec<Rgb> {
        parts.iter().flat_map(|(n, c)| std::iter::repeat_n(*c, *n)).collect()
    }

    #[test]
    fn a_black_and_white_picture_gives_a_grey() {
        for white_text in [true, false] {
            let c = main_colour(&picture(&[(128, BLACK), (128, WHITE)]), white_text).unwrap();
            assert!(c[0] == c[1] && c[1] == c[2], "{c:?}");
        }
    }

    #[test]
    fn text_stays_readable_on_every_colour_in_both_themes() {
        for r in (0..=255u8).step_by(51) {
            for g in (0..=255u8).step_by(51) {
                for b in (0..=255u8).step_by(51) {
                    for (white_text, text) in [(true, WHITE), (false, BLACK)] {
                        let c = main_colour(&[[r, g, b]; 4], white_text).unwrap();
                        assert!(contrast(c, text) >= CONTRAST, "{:?} became {c:?}", [r, g, b]);
                    }
                }
            }
        }
    }

    #[test]
    fn a_very_bright_picture_is_darkened_for_white_text_but_keeps_its_hue() {
        let c = main_colour(&picture(&[(200, [255, 250, 240]), (56, [255, 214, 130])]), true).unwrap();
        assert!(c[0] > c[1] && c[1] > c[2], "{c:?}");
    }

    #[test]
    fn a_vivid_part_beats_a_large_dull_background() {
        let c = main_colour(&picture(&[(220, [70, 72, 78]), (36, [200, 40, 20])]), true).unwrap();
        assert!(c[0] as u32 > 2 * c[2] as u32, "{c:?}");
    }

    #[test]
    fn reds_on_both_sides_of_the_colour_wheels_seam_count_together() {
        let c = main_colour(&picture(&[(50, [200, 0, 15]), (50, [200, 15, 0]), (70, [0, 0, 200])]), true).unwrap();
        assert!(c[0] > c[2], "{c:?}");
    }

    #[test]
    fn nothing_to_look_at_gives_nothing() {
        assert_eq!(main_colour(&[], true), None);
    }

    #[test]
    fn a_black_first_frame_is_noticed_and_a_dark_picture_is_not() {
        assert!(is_black(&picture(&[(250, BLACK), (6, [40, 40, 40])])));
        assert!(!is_black(&picture(&[(128, [10, 10, 30]), (128, [30, 40, 60])])));
    }

    #[test]
    fn easing_starts_and_ends_exactly_and_can_turn_halfway() {
        let ms = Duration::from_millis;
        let e = Ease::still([10, 20, 30]).towards([110, 20, 230], ms(1000));
        assert_eq!(e.at(ms(1000)), [10, 20, 30]);
        assert_eq!(e.at(ms(1300)), [60, 20, 130]);
        assert_eq!(e.at(ms(1600)), [110, 20, 230]);
        assert!(e.moving(ms(1599)) && !e.moving(ms(1600)));
        let back = e.towards([10, 20, 30], ms(1300));
        assert_eq!(back.at(ms(1300)), [60, 20, 130]);
        assert!(!Ease::still([1, 2, 3]).moving(ms(0)));
    }
}
