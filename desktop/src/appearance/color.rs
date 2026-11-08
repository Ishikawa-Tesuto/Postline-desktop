use gpui::Rgba;
#[derive(Clone, Copy)]
pub(crate) struct Hsv {
    pub h: f32,
    pub s: f32,
    pub v: f32,
}
impl Hsv {
    pub fn from_rgb(Rgba { r, g, b, .. }: Rgba, fallback: f32) -> Self {
        let v = r.max(g).max(b);
        let delta = v - r.min(g).min(b);
        let s = if v == 0. { 0. } else { delta / v };
        let h = if delta < 0.0001 {
            fallback
        } else {
            let sector = if v == r {
                (g - b) / delta
            } else if v == g {
                (b - r) / delta + 2.
            } else {
                (r - g) / delta + 4.
            };
            (sector / 6.).rem_euclid(1.)
        };
        Self { h, s, v }
    }
    pub fn rgb(self) -> Rgba {
        let sector = self.h.rem_euclid(1.) * 6.;
        let c = self.v * self.s;
        let x = c * (1. - (sector.rem_euclid(2.) - 1.).abs());
        let m = self.v - c;
        let (r, g, b) = match sector as u8 {
            0 => (c, x, 0.),
            1 => (x, c, 0.),
            2 => (0., c, x),
            3 => (0., x, c),
            4 => (x, 0., c),
            _ => (c, 0., x),
        };
        Rgba {
            r: r + m,
            g: g + m,
            b: b + m,
            a: 1.,
        }
    }
}

/// Keep the warm owner accent legible against any theme surface.
pub(crate) fn owner_accent(background: Rgba) -> Rgba {
    let gold = gpui::rgb(0xf1bd52);
    let bronze = gpui::rgb(0x805000);
    if contrast(gold, background) >= 4.5 {
        gold
    } else if contrast(bronze, background) >= 4.5 {
        bronze
    } else if contrast(gpui::rgb(0xffffff), background) > contrast(gpui::rgb(0), background) {
        gpui::rgb(0xffffff)
    } else {
        gpui::rgb(0)
    }
}
fn contrast(a: Rgba, b: Rgba) -> f32 {
    fn luminance(c: Rgba) -> f32 {
        fn linear(v: f32) -> f32 {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
#[cfg(test)]
mod contrast_tests {
    use super::*;
    #[test]
    fn owner_remains_legible_across_surfaces() {
        for value in [
            0x000000, 0xffffff, 0xfbf7ef, 0x133b50, 0x29252e, 0x777777, 0xffe100, 0x1188ff,
        ] {
            let background = gpui::rgb(value);
            assert!(contrast(owner_accent(background), background) >= 4.5);
        }
    }
}
