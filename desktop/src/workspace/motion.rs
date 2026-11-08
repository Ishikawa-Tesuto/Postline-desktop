use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, ElementId, IntoElement, Styled};

pub(super) use crate::ui::motion::Motion;

pub(super) fn reveal<E>(body: E, id: impl Into<ElementId>, animated: bool) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if animated {
        body.with_animation(
            id,
            Animation::new(Duration::from_millis(115)),
            |body, progress| body.opacity(0.72 + 0.28 * progress),
        )
        .into_any_element()
    } else {
        body.into_any_element()
    }
}
