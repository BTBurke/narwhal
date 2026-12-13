//! Opt-in scroll timing: `MAIL_LIST_TIMING=1 just release`.
//!
//! For each frame that builds list items, records
//! - build: the time spent making the row elements, and
//! - frame work: from the start of that build until the list has painted
//!   (layout, prepaint and paint of the rows included).
//!
//! Frame work over ~16.7 ms would miss a 60 Hz frame. Wall-clock gaps
//! between frames aren't used: they follow the input (wheel events), not
//! the renderer. Prints a summary every few hundred frames.

use std::cell::RefCell;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("MAIL_LIST_TIMING").is_some_and(|v| v != "0"));

const REPORT_EVERY: usize = 120;
const FRAME_BUDGET: Duration = Duration::from_micros(16_667);

#[derive(Default)]
struct Samples {
    /// Start of the current frame's first row build, until the list paints.
    open: Option<Instant>,
    /// Row build time and rows built in the open frame.
    frame_build: Duration,
    frame_rows: usize,
    build: Vec<Duration>,
    work: Vec<Duration>,
    rows: usize,
}

thread_local! {
    static SAMPLES: RefCell<Samples> = RefCell::default();
}

pub fn enabled() -> bool {
    *ENABLED
}

/// Times building one list item; a frame's items add up until it paints.
pub fn row<T>(build: impl FnOnce() -> T) -> T {
    if !*ENABLED {
        return build();
    }
    let start = Instant::now();
    let out = build();
    let took = start.elapsed();
    SAMPLES.with_borrow_mut(|s| {
        s.open.get_or_insert(start);
        s.frame_build += took;
        s.frame_rows += 1;
    });
    out
}

/// Called once the list has painted.
pub fn painted() {
    SAMPLES.with_borrow_mut(|s| {
        let Some(start) = s.open.take() else { return };
        s.work.push(start.elapsed());
        s.build.push(std::mem::take(&mut s.frame_build));
        s.rows = s.rows.max(std::mem::take(&mut s.frame_rows));
        if s.work.len() >= REPORT_EVERY {
            report(s);
            *s = Samples::default();
        }
    });
}

fn report(s: &mut Samples) {
    fn ms(v: &mut [Duration], p: f64) -> f64 {
        if v.is_empty() {
            return 0.;
        }
        v.sort_unstable();
        let i = ((v.len() - 1) as f64 * p).round() as usize;
        v[i].as_secs_f64() * 1000.
    }
    let over = s.work.iter().filter(|d| **d > FRAME_BUDGET).count();
    let build_p50 = ms(&mut s.build, 0.5);
    let build_p99 = ms(&mut s.build, 0.99);
    let work_p50 = ms(&mut s.work, 0.5);
    let work_p99 = ms(&mut s.work, 0.99);
    let work_max = ms(&mut s.work, 1.0);
    tracing::info!(
        frames = s.work.len(),
        rows = s.rows,
        build_p50,
        build_p99,
        work_p50,
        work_p99,
        work_max,
        over,
        "list timing"
    );
}
