//! Geometry of real, currently rendered media. No image bytes or textures live here.
use super::media_player::Surface;
use gpui::{canvas, div, point, px, size, Bounds, Div, HitboxBehavior, HitboxId, IntoElement, ParentElement, Pixels, Size, Styled, Window};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct Key {
    pub revision: u64,
    pub surface: Surface,
    pub message: u64,
    pub index: Option<usize>,
    pub embed_slot: Option<String>,
    pub source: String,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Anchor {
    pub bounds: Bounds<Pixels>,
    pub clip: Bounds<Pixels>,
    viewport: Size<Pixels>,
    hitbox: HitboxId,
}
impl Anchor {
    pub fn matches_viewport(&self, window: &Window) -> bool {
        self.viewport == window.viewport_size()
    }
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, Anchor>,
    hidden_image: Option<Key>,
}

#[derive(Clone, Default)]
pub(super) struct Registry(Rc<RefCell<State>>);
impl Registry {
    pub fn get(&self, key: &Key, window: &Window) -> Option<Anchor> {
        let anchor = *self.0.borrow().entries.get(key)?;
        (anchor.matches_viewport(window) && window.has_rendered_hitbox(anchor.hitbox))
            .then_some(anchor)
    }

    pub fn hide_image(&self, key: Option<Key>) {
        self.0.borrow_mut().hidden_image = key;
    }

    pub fn image_hidden(&self, key: &Key) -> bool {
        self.0.borrow().hidden_image.as_ref() == Some(key)
    }

    pub fn tracker(&self, key: Key, aspect: f32) -> gpui::Canvas<()> {
        self.observer(key, aspect).element()
    }

    pub fn observer(&self, key: Key, aspect: f32) -> Tracker {
        Tracker { registry: self.clone(), key, aspect }
    }
}

/// Attached to the actual inline image/video viewport, not to the message row.
/// Register only during prepaint; a measurement-only row cannot become an origin.
pub(super) struct Tracker {
    registry: Registry,
    key: Key,
    aspect: f32,
}
impl Tracker {
    pub fn record(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        if !self.aspect.is_finite() || self.aspect <= 0. || !positive(bounds) { return; }
        let bounds = contain(bounds, self.aspect);
        let clip = bounds.intersect(&window.content_mask().bounds);
        if !positive(clip) { return; }
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut state = self.registry.0.borrow_mut();
        let entries = &mut state.entries;
        // Bounded metadata cache. An evicted origin merely uses the fade fallback.
        if entries.len() >= 512 && !entries.contains_key(&self.key) {
            if let Some(old) = entries.keys().next().cloned() { entries.remove(&old); }
        }
        entries.insert(self.key.clone(), Anchor { bounds, clip, viewport: window.viewport_size(), hitbox: hitbox.id });
    }

    pub fn element(self) -> gpui::Canvas<()> {
        canvas(move |bounds, window, _| self.record(bounds, window), |_, _, _, _| {})
            .absolute().inset_0()
    }
}

pub(super) fn positive(bounds: Bounds<Pixels>) -> bool {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    w.is_finite() && h.is_finite() && w > 0. && h > 0.
}

pub(super) fn contain(bounds: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let width = w.min(h * aspect);
    let height = width / aspect;
    Bounds::new(point(bounds.origin.x + px((w - width) / 2.), bounds.origin.y + px((h - height) / 2.)), size(px(width), px(height)))
}

pub(super) fn interpolate(from: Bounds<Pixels>, to: Bounds<Pixels>, progress: f32) -> Bounds<Pixels> {
    let t = progress.clamp(0., 1.);
    if t == 0. { return from; }
    if t == 1. { return to; }
    let lerp = |a: Pixels, b: Pixels| a + (b - a) * t;
    Bounds::new(point(lerp(from.origin.x, to.origin.x), lerp(from.origin.y, to.origin.y)),
        size(lerp(from.size.width, to.size.width), lerp(from.size.height, to.size.height)))
}

/// Both rectangles are expressed in window coordinates. Interpolating the mask
/// as well as the media bounds also handles a partly scrolled-out thumbnail.
#[derive(Clone, Copy)]
pub(super) struct Flight {
    pub bounds: Bounds<Pixels>,
    pub clip: Bounds<Pixels>,
}
impl Flight {
    pub fn new(anchor: Anchor, destination: Bounds<Pixels>, clip: Bounds<Pixels>, progress: f32) -> Self {
        Self {
            bounds: interpolate(anchor.bounds, destination, progress),
            clip: interpolate(anchor.clip, clip, progress),
        }
    }

    pub fn layer(self, picture: impl IntoElement) -> Div {
        div().absolute().left(self.clip.origin.x).top(self.clip.origin.y)
            .w(self.clip.size.width).h(self.clip.size.height).overflow_hidden()
            .child(div().absolute()
                .left(self.bounds.origin.x - self.clip.origin.x)
                .top(self.bounds.origin.y - self.clip.origin.y)
                .w(self.bounds.size.width).h(self.bounds.size.height)
                .child(picture))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }
    #[test]
    fn flight_preserves_endpoints_and_aspect() {
        let from = rect(40., 100., 160., 90.);
        let to = rect(200., 80., 800., 450.);
        assert_eq!(interpolate(from, to, 0.), from);
        assert_eq!(interpolate(from, to, 1.), to);
        assert_eq!(interpolate(from, to, 0.5), rect(120., 90., 480., 270.));
        for i in 0..=100 {
            let r = interpolate(from, to, i as f32 / 100.);
            assert!((f32::from(r.size.width) / f32::from(r.size.height) - 16. / 9.).abs() < 0.0001);
        }
    }
    #[test]
    fn hidden_identity_is_scoped_to_account_surface_and_attachment() {
        let registry = Registry::default();
        let key = Key { revision: 1, surface: Surface::History, message: 7,
            index: Some(0), embed_slot: None, source: "image.png".into() };
        registry.hide_image(Some(key.clone()));
        assert!(registry.image_hidden(&key));
        assert!(!registry.image_hidden(&Key { revision: 2, ..key.clone() }));
        assert!(!registry.image_hidden(&Key { surface: Surface::VoiceChat, ..key.clone() }));
        assert!(!registry.image_hidden(&Key { index: Some(1), ..key.clone() }));
        registry.hide_image(None);
        assert!(!registry.image_hidden(&key));
    }

    #[test]
    fn contain_tracks_letterboxed_image_and_partial_visibility() {
        let b = contain(rect(20., 30., 200., 200.), 2.);
        assert_eq!(b, rect(20., 80., 200., 100.));
        assert_eq!(b.intersect(&rect(0., 100., 500., 500.)), rect(20., 100., 200., 80.));
    }
}
