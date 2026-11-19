use serde::{Deserialize, Serialize};

use super::MARGIN;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct FloatingBounds {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Clone, Copy)]
pub(crate) enum Edge {
    Start,
    End,
}

#[derive(Clone, Copy)]
pub(crate) struct ResizeEdges {
    pub(crate) horizontal: Option<Edge>,
    pub(crate) vertical: Option<Edge>,
}

pub(crate) struct FloatingArea {
    horizontal: Axis,
    vertical: Axis,
}

struct Axis {
    start: f32,
    end: f32,
    minimum: f32,
    visible: Option<f32>,
}

impl Axis {
    fn new(length: f32, minimum: f32, visible: Option<f32>) -> Self {
        let start = MARGIN.min(length / 2.0);
        let end = length - start;
        let minimum = minimum.min(end - start);
        Self { start, end, minimum, visible }
    }

    fn max_size(&self) -> f32 {
        self.end - self.start
    }

    fn max_start(&self, size: f32) -> f32 {
        self.end - self.visible.map_or(size, |visible| visible.min(size))
    }

    fn fit(&self, origin: f32, size: f32) -> (f32, f32) {
        let size = size.clamp(self.minimum, self.max_size());
        (origin.clamp(self.start, self.max_start(size).max(self.start)), size)
    }

    fn resize(&self, origin: f32, size: f32, change: f32, edge: Option<Edge>) -> (f32, f32) {
        match edge {
            None => (origin, size),
            Some(Edge::Start) => {
                let end = origin + size;
                let min_size = self.visible.map_or(self.minimum, |_| {
                    self.minimum.max(end - self.max_start(size))
                });
                let max_size = (end - self.start).min(self.max_size());
                let size = (size - change).clamp(min_size.min(max_size), max_size);
                (end - size, size)
            }
            Some(Edge::End) => {
                let max_size = (self.end - origin).max(self.minimum);
                (origin, (size + change).clamp(self.minimum, max_size))
            }
        }
    }
}

impl FloatingArea {
    pub(crate) fn new(viewport: (f32, f32), minimum: (f32, f32), header: f32) -> Self {
        Self {
            horizontal: Axis::new(viewport.0, minimum.0, None),
            vertical: Axis::new(viewport.1, minimum.1, Some(header)),
        }
    }

    pub(crate) fn fit(&self, bounds: FloatingBounds) -> FloatingBounds {
        let (x, width) = self.horizontal.fit(bounds.x, bounds.width);
        let (y, height) = self.vertical.fit(bounds.y, bounds.height);
        FloatingBounds { x, y, width, height }
    }

    pub(crate) fn resize(&self, bounds: FloatingBounds, delta: (f32, f32), edges: ResizeEdges) -> FloatingBounds {
        let bounds = self.fit(bounds);
        let (x, width) = self.horizontal.resize(bounds.x, bounds.width, delta.0, edges.horizontal);
        let (y, height) = self.vertical.resize(bounds.y, bounds.height, delta.1, edges.vertical);
        self.fit(FloatingBounds { x, y, width, height })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> FloatingBounds {
        FloatingBounds { x: 520.0, y: 100.0, width: 368.0, height: 400.0 }
    }

    #[test]
    fn bottom_left_corner_grows_at_right_edge() {
        let area = FloatingArea::new((900.0, 700.0), (300.0, 220.0), 44.0);
        let resized = area.resize(sample(), (-100.0, 80.0), ResizeEdges {
            horizontal: Some(Edge::Start),
            vertical: Some(Edge::End),
        });
        assert_eq!(resized, FloatingBounds { x: 420.0, y: 100.0, width: 468.0, height: 480.0 });
    }

    #[test]
    fn opposite_edges_stay_fixed_at_the_minimum_size() {
        let area = FloatingArea::new((900.0, 700.0), (300.0, 220.0), 44.0);
        let resized = area.resize(sample(), (500.0, 550.0), ResizeEdges {
            horizontal: Some(Edge::Start),
            vertical: Some(Edge::Start),
        });
        assert_eq!(resized, FloatingBounds { x: 588.0, y: 280.0, width: 300.0, height: 220.0 });
    }

    #[test]
    fn can_move_below_viewport_but_keep_entire_header_visible() {
        let area = FloatingArea::new((900.0, 700.0), (300.0, 220.0), 44.0);
        let bounds = area.fit(FloatingBounds { x: 800.0, y: 690.0, ..sample() });
        assert_eq!(bounds.x + bounds.width, 888.0);
        assert_eq!(bounds.y + 44.0, 688.0);
        assert!(bounds.y + bounds.height > 700.0);
        let resized = area.resize(bounds, (0.0, 500.0), ResizeEdges {
            horizontal: None,
            vertical: Some(Edge::Start),
        });
        assert_eq!(bounds, resized);
    }

    #[test]
    fn small_window_temporarily_limits_preferred_bounds() {
        let original = sample();
        let small = FloatingArea::new((200.0, 180.0), (300.0, 220.0), 44.0);
        let large = FloatingArea::new((900.0, 700.0), (300.0, 220.0), 44.0);
        let fitted = small.fit(original);
        assert_eq!(fitted.width, 176.0);
        assert_eq!(fitted.height, 156.0);
        assert_eq!(large.fit(original), original);
    }
}
