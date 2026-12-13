//! Opt-in reader frame timing: `MAIL_READER_TIMING=1 just release`
//! (a number above 1 sets how many frames each summary covers).
//!
//! Frame work: from the start of building the reader until its last child
//! has painted (layout, prepaint and paint of the body included). Over
//! ~16.7 ms misses a 60 Hz frame. Prints a summary every 120 frames.
//!
//! Frame gaps: when part of the window redraws without the shell (the
//! virtualised body scrolling itself), only the time between presented
//! frames tells. [`watch_frames`] logs gaps over 20 ms in each second that
//! had frames: with steady input, those are dropped frames.

use std::cell::RefCell;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui_kit::*;

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("MAIL_READER_TIMING").is_some_and(|v| v != "0"));

static REPORT_EVERY: LazyLock<usize> = LazyLock::new(|| {
    std::env::var("MAIL_READER_TIMING")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 1)
        .unwrap_or(120)
});

#[derive(Default)]
struct Samples {
    open: Option<Instant>,
    work: Vec<Duration>,
}

thread_local! {
    static SAMPLES: RefCell<Samples> = RefCell::default();
}

#[derive(Default)]
struct Gaps {
    last: Option<Instant>,
    second: Option<Instant>,
    frames: usize,
    slow: usize,
    worst: Duration,
}

thread_local! {
    static GAPS: RefCell<Gaps> = RefCell::default();
}

/// Start the frame-gap log for this window, if timing is on.
pub fn watch_frames(window: &mut Window) {
    if *ENABLED {
        window.on_next_frame(|window, _| frame(window));
    }
}

fn frame(window: &mut Window) {
    let now = Instant::now();
    GAPS.with_borrow_mut(|g| {
        if let Some(last) = g.last {
            let gap = now - last;
            g.frames += 1;
            if gap > Duration::from_millis(20) {
                g.slow += 1;
            }
            g.worst = g.worst.max(gap);
        }
        g.last = Some(now);
        let second = *g.second.get_or_insert(now);
        if now - second >= Duration::from_secs(1) {
            // Idle seconds have no slow frames; skip them.
            if g.slow > 0 || g.worst > Duration::from_millis(18) {
                tracing::info!(
                    frames = g.frames,
                    slow = g.slow,
                    worst = ?g.worst,
                    "frame gaps"
                );
            }
            *g = Gaps {
                last: Some(now),
                second: Some(now),
                ..Default::default()
            };
        }
    });
    window.on_next_frame(|window, _| frame(window));
}

/// Call when the reader starts building.
pub fn start() {
    if *ENABLED {
        SAMPLES.with_borrow_mut(|s| s.open = Some(Instant::now()));
    }
}

/// An empty element that records the frame when it paints; put it last.
pub fn marker() -> Option<impl IntoElement> {
    (*ENABLED).then(|| {
        canvas(|_, _, _| {}, |_, _, _, _| painted())
            .absolute()
            .size_0()
    })
}

fn painted() {
    SAMPLES.with_borrow_mut(|s| {
        let Some(open) = s.open.take() else {
            return;
        };
        s.work.push(open.elapsed());
        if s.work.len() >= *REPORT_EVERY {
            let mut w = std::mem::take(&mut s.work);
            w.sort();
            let pct = |p: f64| w[((w.len() - 1) as f64 * p) as usize];
            let over = w.iter().filter(|d| d.as_micros() > 16_667).count();
            tracing::info!(
                frames = w.len(),
                p50 = ?pct(0.5),
                p95 = ?pct(0.95),
                max = ?w[w.len() - 1],
                over,
                "reader frames"
            );
        }
    });
}
