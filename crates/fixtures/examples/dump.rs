//! Prints the folder tree, the newest messages in a folder, and one body.
//!
//! cargo run -p fixtures --example dump -- [FOLDER] [SEED]

use std::time::Instant;

use fixtures::{GenerateOptions, generate};

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = args.next().unwrap_or_else(|| "Inbox".to_owned());
    let mut options = GenerateOptions::default();
    if let Some(seed) = args.next() {
        options.seed = seed.parse().expect("SEED is a number");
    }

    let started = Instant::now();
    let store = generate(&options);
    println!(
        "{} messages, {} threads, {} contacts in {:?}\n",
        store.messages().len(),
        store.threads().len(),
        store.contacts().len(),
        started.elapsed()
    );

    for mailbox in store.mailboxes() {
        println!(
            "{}{:<24} {:>6} {:>5} unread",
            "  ".repeat(store.depth(mailbox.id)),
            mailbox.name,
            mailbox.total,
            mailbox.unread
        );
    }

    let Some(mailbox) = store.mailboxes().iter().find(|m| m.name == folder) else {
        eprintln!("no folder named {folder}");
        std::process::exit(1);
    };
    println!("\n== {} (newest 15)", mailbox.name);
    for id in store.messages_in(mailbox.id).iter().take(15) {
        let m = store.message(*id);
        let from = store.contact(m.from);
        let badge = from
            .atproto
            .as_ref()
            .map_or(String::new(), |a| format!(" @{}", a.handle));
        println!(
            "{} {} {:<28} {}\n      {}",
            m.received_at.strftime("%Y-%m-%d %H:%M"),
            if m.flags.seen { ' ' } else { '•' },
            format!("{}{badge}", from.name),
            m.subject,
            m.snippet
        );
    }
    if let Some(id) = store.messages_in(mailbox.id).first() {
        println!("\n== body of the newest\n\n{}", store.body(*id));
    }
}
