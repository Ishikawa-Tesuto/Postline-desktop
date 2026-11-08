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
