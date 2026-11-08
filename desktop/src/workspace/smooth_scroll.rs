//! Smooth discrete mouse-wheel scrolling without competing with native GPUI
//! trackpad scrolling. Each region has exactly one animation and clamps to its
//! measured scroll range. Do not apply to virtualized chat history: GPUI
//! ListState's estimated scrollbar extent is unreliable before items paint.
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{canvas, point, px, AppContext, Context, IntoElement, ScrollHandle, WeakEntity, Window};

use super::Workspace;

#[derive(Clone, Copy)]
pub(super) enum VerticalRegion {
    Conversations,
    Friends,
    ServerRail,
    Channels,
}

#[derive(Clone, Copy)]
struct Spring {
    target: f32,
    velocity: f32,
    last_frame: Instant,
    last_input: Instant,
}

impl Spring {
    fn new(target: f32) -> Self {
        let now = Instant::now();
        Self { target, velocity: 0.0, last_frame: now, last_input: now }
    }

    /// An exact, critically damped spring step: no restart for successive ticks.
    fn step(&mut self, position: f32) -> f32 {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;
        let omega = 20.0_f32;
        let decay = (-omega * dt).exp();
        let error = position - self.target;
        let increment = (self.velocity + omega * error) * dt;
        self.velocity = (self.velocity - omega * increment) * decay;
        self.target + (error + increment) * decay
    }

    fn done(&self, position: f32) -> bool {
        ((position - self.target).abs() < 0.65 && self.velocity.abs() < 4.0)
            || self.last_input.elapsed() > Duration::from_millis(550)
    }
}

#[derive(Default)]
pub(super) struct VerticalWheel {
    pub(super) handle: ScrollHandle,
    spring: Option<Spring>,
    epoch: u64,
}

impl VerticalWheel {
    fn cancel(&mut self) {
        if self.spring.take().is_some() {
            self.epoch = self.epoch.wrapping_add(1);
        }
    }
}

impl Workspace {
    fn wheel_state(&mut self, region: VerticalRegion) -> &mut VerticalWheel {
        match region {
            VerticalRegion::Conversations => &mut self.dm_wheel,
            VerticalRegion::Friends => &mut self.friends_wheel,
            VerticalRegion::ServerRail => &mut self.rail_wheel,
            VerticalRegion::Channels => &mut self.channels_wheel,
        }
    }

    fn vertical_handle(&self, region: VerticalRegion) -> &ScrollHandle {
        match region {
            VerticalRegion::Conversations => &self.dm_wheel.handle,
            VerticalRegion::Friends => &self.friends_wheel.handle,
            VerticalRegion::ServerRail => &self.rail_wheel.handle,
            VerticalRegion::Channels => &self.channels_wheel.handle,
        }
    }

    fn vertical_position(&self, region: VerticalRegion) -> (f32, f32) {
        let handle = self.vertical_handle(region);
        (
            -f32::from(handle.offset().y),
            f32::from(handle.max_offset().height).max(0.0),
        )
    }

    fn set_vertical_position(&self, region: VerticalRegion, position: f32) {
        let handle = self.vertical_handle(region);
        handle.set_offset(point(handle.offset().x, px(-position)));
    }

    fn queue_vertical_wheel(
        &mut self,
        region: VerticalRegion,
        amount: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (current, max) = self.vertical_position(region);
        if amount.abs() < 0.01 {
            return false;
        }

        // Normal scroll containers have a measured ScrollHandle range.
        // Unlike ListState's virtual history, this range is safe to clamp.
        if max < 0.75
            || (amount < 0.0 && current <= 0.75)
            || (amount > 0.0 && current >= max - 0.75)
        {
            self.wheel_state(region).cancel();
            return true;
        }

        let wheel = self.wheel_state(region);
        let base = wheel.spring.map_or(current, |spring| spring.target.clamp(0.0, max));
        let target = (base + amount).clamp(0.0, max);
        if wheel.spring.is_none() && (target - current).abs() < 0.75 {
            return true;
        }
        if let Some(spring) = &mut wheel.spring {
            spring.target = target;
            spring.last_input = Instant::now();
        } else {
            wheel.spring = Some(Spring::new(target));
            wheel.epoch = wheel.epoch.wrapping_add(1);
            Self::animate_vertical(cx.weak_entity(), region, wheel.epoch, window);
        }
        true
    }

    fn animate_vertical(weak: WeakEntity<Self>, region: VerticalRegion, epoch: u64, window: &Window) {
        window.on_next_frame(move |window, cx| {
            let continue_animation = weak.update(cx, |view, cx| {
                if view.wheel_state(region).epoch != epoch {
                    return false;
                }
                let (current, max) = view.vertical_position(region);
                let (position, done) = {
                    let wheel = view.wheel_state(region);
                    let Some(spring) = wheel.spring.as_mut() else { return false; };
                    spring.target = spring.target.clamp(0.0, max);
                    if max < 0.75
                        || (spring.target < 0.75 && current < 0.75)
                        || (spring.target >= max - 0.75 && current >= max - 0.75)
                    {
                        (current, true)
                    } else {
                        let next = spring.step(current).clamp(0.0, max);
                        let done = spring.done(next)
                            || (spring.target < 0.75 && next < 0.75)
                            || (spring.target >= max - 0.75 && next >= max - 0.75);
                        (if done { spring.target } else { next }, done)
                    }
                };
                if done {
                    view.wheel_state(region).spring = None;
                }
                if (position - current).abs() > 0.25 {
                    view.set_vertical_position(region, position);
                    // Only redraw the main content for ordinary scroll containers.
                    view.base_surface.update(cx, |_, cx| cx.notify());
                }
                !done
            }).unwrap_or(false);
            if continue_animation {
                Self::animate_vertical(weak, region, epoch, window);
            }
        });
    }

    /// Capture only discrete mouse-wheel events for ordinary scroll containers.
    /// Virtualized chat history and pixel-precise touchpads stay native to GPUI.
    pub(super) fn vertical_wheel_mask(&self, region: VerticalRegion, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.weak_entity();
        canvas(|_, _, _| {}, move |bounds, _, window, _| {
            window.on_mouse_event(move |event: &gpui::ScrollWheelEvent, phase, window, cx| {
                if phase != gpui::DispatchPhase::Capture || !bounds.contains(&event.position) {
                    return;
                }
                if event.delta.precise() {
                    let _ = weak.update(cx, |view, _| view.wheel_state(region).cancel());
                    return;
                }
                let delta = event.delta.pixel_delta(px(20.0));
                let dy = f32::from(delta.y);
                let dx = f32::from(delta.x);
                if dy.abs() < 0.01 || dx.abs() > dy.abs() {
                    return;
                }
                let handled = weak.update(cx, |view, cx| {
                    if view.modal.is_some() || view.inbox.visible()
                        || view.context_menu.is_some() || view.profile_popover.is_some()
                    {
                        return false;
                    }
                    view.queue_vertical_wheel(region, (-dy).clamp(-120.0, 120.0), window, cx)
                }).unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                }
            });
        }).absolute().inset_0()
    }
}
