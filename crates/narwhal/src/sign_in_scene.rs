//! The picture behind signing in: the Atmosphere's sky over the sea the mail
//! is in, and the narwhal at the waterline.
//!
//! Each step of signing in has a [`Pose`]: the narwhal dives to look for the
//! mailbox and comes up with the mail. A new pose is one eased move from
//! wherever the last one had got to; then nothing moves, except while the
//! lookup runs. With reduced motion the poses just change.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::assets::{SIGN_IN_CLOUD, SIGN_IN_ENVELOPE, SIGN_IN_NARWHAL};
use crate::theme::color::alpha;
use crate::theme::tokens::SignInTokens;

const MOVE: Duration = Duration::from_millis(1100);

/// The window the scene was drawn for; everything scales from it.
const DRAWN: (f32, f32) = (1440., 912.);

/// Narrower than this, the words take the width and the narwhal waits under
/// the water.
const NARROW: f32 = 900.;

/// The narwhal's picture, width over height.
const NARWHAL_ASPECT: f32 = 683. / 1024.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    /// 0 at the surface, 1 well under it.
    pub dive: f32,
    /// How far the envelopes have come up: 0 in the deep, 1 at the surface.
    pub rise: f32,
    /// How much of the envelopes shows.
    pub mail: f32,
}

impl Pose {
    pub(crate) const WAITING: Pose = Pose {
        dive: 0.,
        rise: 0.,
        mail: 1.,
    };
    pub(crate) const LOOKING: Pose = Pose {
        dive: 1.,
        rise: 0.,
        mail: 1.,
    };
    pub(crate) const FOUND: Pose = Pose {
        dive: 0.,
        rise: 1.,
        mail: 1.,
    };
    pub(crate) const NO_MAIL: Pose = Pose {
        dive: 0.,
        rise: 0.,
        mail: 0.,
    };

    fn toward(self, to: Pose, by: f32) -> Pose {
        let mix = |a: f32, b: f32| a + (b - a) * by;
        Pose {
            dive: mix(self.dive, to.dive),
            rise: mix(self.rise, to.rise),
            mail: mix(self.mail, to.mail),
        }
    }
}

/// The pose on its way to the step's.
pub(crate) struct Scene {
    from: Pose,
    to: Pose,
    since: Instant,
    opened: Instant,
}

/// What to draw in this frame.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub pose: Pose,
    /// 1 as a move starts, 0 once it has settled.
    stir: f32,
    /// Seconds, for the waves; stands still when nothing moves.
    time: f32,
}

impl Scene {
    /// The narwhal comes up as the screen opens.
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            from: Pose::LOOKING,
            to: Pose::WAITING,
            since: now,
            opened: now,
        }
    }

    /// Head for `pose`, and the frame to draw now. `alive` keeps the water
    /// moving after the move is over.
    pub(crate) fn frame(&mut self, pose: Pose, alive: bool, window: &Window, cx: &App) -> Frame {
        let now = Instant::now();
        if self.to != pose {
            self.from = self.at(now);
            self.to = pose;
            self.since = now;
        }
        if cx.reduce_motion() {
            return Frame {
                pose,
                stir: 0.,
                time: 0.,
            };
        }
        let done = self.progress(now);
        if done < 1. || alive {
            window.request_animation_frame();
        }
        // The clock stops with the move, so the last frame is where the
        // water rests.
        let until = if alive {
            now
        } else {
            now.min(self.since + MOVE)
        };
        Frame {
            pose: self.at(now),
            stir: 1. - ease_out(done),
            time: until.duration_since(self.opened).as_secs_f32(),
        }
    }

    fn progress(&self, now: Instant) -> f32 {
        (now.duration_since(self.since).as_secs_f32() / MOVE.as_secs_f32()).min(1.)
    }

    fn at(&self, now: Instant) -> Pose {
        self.from.toward(self.to, ease_out(self.progress(now)))
    }
}

fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(4)
}

/// Where things go in a window of a given size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub width: f32,
    pub height: f32,
    /// 1 at the size the scene was drawn for.
    pub scale: f32,
    /// The water's surface, from the top.
    pub water: f32,
    /// The words' left edge and width.
    pub column: (f32, f32),
    pub narrow: bool,
}

impl Layout {
    /// `above` is the height the words need over the water, title bar
    /// included; the water gives way to them.
    pub(crate) fn new(width: f32, height: f32, above: f32) -> Self {
        let narrow = width < NARROW;
        let scale = (width / DRAWN.0).min(height / DRAWN.1).clamp(0.6, 1.3);
        let left = if narrow { 32. } else { width * 0.425 };
        Self {
            width,
            height,
            scale,
            water: (height * 0.45).max(above).min(height - 96.),
            column: (left, (width - left - 32.).min(760. * scale.max(1.))),
            narrow,
        }
    }

    /// The narwhal's left, top, width and height.
    fn narwhal(&self, dive: f32) -> (f32, f32, f32, f32) {
        let below = self.height - self.water;
        let height = if self.narrow {
            (below * 1.1).min(340.)
        } else {
            540. * self.scale
        };
        let width = height * NARWHAL_ASPECT;
        if self.narrow {
            // Already under; a dive only takes it a little deeper.
            let top = self.water + 14. + dive * below * 0.18;
            return (self.width - width - 20., top, width, height);
        }
        let left = self.column.0 - width - 16. * self.scale;
        // Waterline at the flippers; a dive clears the surface.
        let top = self.water - height * (0.5 - 0.56 * dive);
        (left, top, width, height)
    }
}

/// The surface at `x`: two waves, higher while something moves.
fn surface(x: f32, layout: &Layout, frame: &Frame) -> f32 {
    let size = layout.scale * (9. + 9. * frame.stir);
    let long = (x / (430. * layout.scale) + 0.12 + frame.time * 0.16) * TAU;
    let short = (x / (233. * layout.scale) - frame.time * 0.11) * TAU;
    layout.water + size * (long.sin() + 0.35 * short.sin())
}

/// The sky, the sea and what is in them, to lay the words over.
pub(crate) fn render(layout: Layout, frame: Frame, t: &SignInTokens) -> impl IntoElement + use<> {
    let Layout {
        width,
        height,
        scale,
        water,
        ..
    } = layout;
    let (sea, deep, foam, drift) = (t.sea, t.sea_deep, t.foam, t.drift);

    // Clouds keep clear of the words.
    let clouds = [(0.02, 0.58, 178.), (0.145, 0.76, 68.), (0.79, 0.15, 110.)].map(
        |(x, y, w): (f32, f32, f32)| {
            let w = w * scale;
            svg()
                .path(SIGN_IN_CLOUD)
                .absolute()
                .left(px(x * width))
                .top(px(y * water - w * 0.18))
                .w(px(w))
                .h(px(w * 66. / 180.))
                .text_color(t.cloud)
                // The words are over them in a narrow window.
                .when(layout.narrow && x < 0.5, |cloud| cloud.invisible())
        },
    );

    // Left, how deep (0 the surface, 1 the bottom), width, tilt, and where
    // it comes up.
    let envelopes = [
        (0.419, 0.37, 74., -0.21, 0.49),
        (0.508, 0.57, 58., 0.19, 0.60),
        (0.357, 0.74, 56., -0.17, 0.415),
        (0.455, 0.9, 44., -0.26, 0.70),
    ];
    // Between the small print and the narwhal.
    let envelopes = if layout.narrow {
        vec![
            (0.64, 0.34, 62., -0.21, 0.61),
            (0.61, 0.76, 50., 0.19, 0.73),
        ]
    } else {
        envelopes.to_vec()
    };
    let mail =
        envelopes
            .into_iter()
            .map(move |(x, depth, w, tilt, up): (f32, f32, f32, f32, f32)| {
                let rise = frame.pose.rise;
                let w = w * scale;
                let x = (x + (up - x) * rise) * width;
                let down = water + depth * (height - water);
                let afloat = surface(x, &layout, &frame) + 20. * scale;
                let y = down + (afloat - down) * rise;
                let bubbles = [(14., -10., 7.), (24., -32., 11.), (38., -62., 12.)].map(
                    |(bx, by, size): (f32, f32, f32)| {
                        let (bx, by) = (x + bx * scale, y - w * 0.3 + by * scale);
                        // None in the air.
                        let wet = by > surface(bx, &layout, &frame) + size * scale;
                        bubble(bx, by, size * scale, drift)
                            .opacity(frame.pose.mail * (1. - rise))
                            .when(!wet, |bubble| bubble.invisible())
                    },
                );
                div().children(bubbles).child(
                    svg()
                        .path(SIGN_IN_ENVELOPE)
                        .absolute()
                        .left(px(x - w / 2.))
                        .top(px(y - w * 0.36))
                        .w(px(w))
                        .h(px(w * 52. / 72.))
                        .text_color(drift)
                        .opacity(frame.pose.mail)
                        .with_transformation(Transformation::rotate(radians(tilt))),
                )
            });

    let (left, top, w, h) = layout.narwhal(frame.pose.dive);
    let narwhal = img(SIGN_IN_NARWHAL)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(w))
        .h(px(h));

    let back = water_layer(layout, frame, move |path, _, window| {
        window.paint_path(
            path,
            linear_gradient(
                180.,
                linear_color_stop(sea, 0.),
                linear_color_stop(deep, 1.),
            ),
        )
    });
    // The same water again, thin, in front of the narwhal.
    let front = water_layer(layout, frame, move |path, line, window| {
        window.paint_path(path, alpha(sea, 0.3));
        if let Some(line) = line {
            window.paint_path(line, foam);
        }
    });
    let spray = [0.11, 0.131, 0.415, 0.434, 0.68, 0.698, 0.93, 0.948]
        .into_iter()
        .enumerate()
        .map(move |(ix, x): (usize, f32)| {
            let size = if ix % 2 == 0 { 11. } else { 8. } * scale;
            let x = x * width;
            // Out of the way of mail at the surface.
            bubble(x, surface(x, &layout, &frame) + 13. * scale, size, foam)
                .opacity(1. - frame.pose.rise * frame.pose.mail)
                // With little water the small print is right under the waves.
                .when(
                    layout.narrow && height - water < 140. && x < width * 0.55,
                    |bubble| bubble.invisible(),
                )
        });

    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .bg(t.sky)
        .children(clouds)
        .child(back)
        .children(mail)
        .child(narwhal)
        .child(front)
        .children(spray)
}

fn bubble(x: f32, y: f32, size: f32, color: Hsla) -> Div {
    div()
        .absolute()
        .left(px(x - size / 2.))
        .top(px(y - size / 2.))
        .size(px(size))
        .rounded_full()
        .bg(color)
}

/// A canvas over the whole scene, given the water's shape and its foam line.
fn water_layer(
    layout: Layout,
    frame: Frame,
    paint: impl Fn(Path, Option<Path>, &mut Window) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let at = |x: f32, y: f32| bounds.origin + point(px(x), px(y));
            let mut body = PathBuilder::fill();
            let mut line = PathBuilder::stroke(px((6. * layout.scale).max(3.)));
            let steps = (layout.width / 6.).ceil() as usize;
            for ix in 0..=steps {
                let x = layout.width * ix as f32 / steps as f32;
                let p = at(x, surface(x, &layout, &frame));
                if ix == 0 {
                    body.move_to(p);
                    line.move_to(p);
                } else {
                    body.line_to(p);
                    line.line_to(p);
                }
            }
            body.line_to(at(layout.width, layout.height));
            body.line_to(at(0., layout.height));
            body.close();
            if let Ok(body) = body.build() {
                paint(body, line.build().ok(), window);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::{Layout, Pose, ease_out};

    #[test]
    fn the_narwhal_keeps_clear_of_the_words() {
        for (w, h) in [(1440., 912.), (1280., 800.), (920., 700.), (2560., 1400.)] {
            let layout = Layout::new(w, h, 300.);
            let (left, _, width, _) = layout.narwhal(0.);
            assert!(!layout.narrow, "{w}x{h}");
            assert!(left + width <= layout.column.0, "{w}x{h}: {layout:?}");
            assert!(left > -0.2 * width, "{w}x{h}: {left}");
        }
    }

    #[test]
    fn a_small_window_puts_the_narwhal_under_water() {
        let layout = Layout::new(640., 420., 300.);
        assert!(layout.narrow);
        assert!(layout.narwhal(0.).1 > layout.water);
        assert!(layout.column.0 + layout.column.1 <= 640.);
    }

    #[test]
    fn the_water_gives_way_to_the_words() {
        assert_eq!(Layout::new(1280., 800., 300.).water, 360.);
        assert_eq!(Layout::new(1280., 800., 430.).water, 430.);
    }

    #[test]
    fn a_dive_clears_the_surface() {
        let layout = Layout::new(1280., 800., 300.);
        assert!(layout.narwhal(0.).1 < layout.water);
        assert!(layout.narwhal(1.).1 > layout.water);
    }

    #[test]
    fn moves_end_on_the_pose() {
        let end = Pose::LOOKING.toward(Pose::FOUND, ease_out(1.));
        assert_eq!(end, Pose::FOUND);
    }
}
