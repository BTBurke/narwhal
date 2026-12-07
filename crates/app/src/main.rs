//! Design-spike shell. The three-pane layout, theming and synthetic data are
//! tracked in the `bug` tracker under the "Design spike" issue.

use std::rc::Rc;
use std::time::{Duration, Instant};

use fixtures::{GenerateOptions, MailStore};
use gpui_kit::*;

struct Shell {
    store: Rc<MailStore>,
    load_time: Duration,
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let summary = format!(
            "{} messages in {} folders, generated in {} ms",
            self.store.messages().len(),
            self.store.mailboxes().len(),
            self.load_time.as_millis()
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .items_center()
            .justify_center()
            .child("email-client design spike")
            .child(summary)
    }
}

fn main() {
    let started = Instant::now();
    let store = Rc::new(fixtures::generate(&GenerateOptions::default()));
    let load_time = started.elapsed();
    eprintln!(
        "synthetic mail: {} messages in {load_time:?}",
        store.messages().len()
    );

    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Shell { store, load_time }))
            .expect("failed to open window");
        cx.activate(true);
    });
}
