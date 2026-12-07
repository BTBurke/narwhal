//! Message bodies, generated on demand from each message's seed so a large
//! store doesn't hold every body in memory.
//!
//! [`opening`] must be the first thing drawn from a body's RNG: the
//! generator calls it to build the snippet, and [`render`] calls it again to
//! start the body, so both see the same first paragraph.

use std::fmt::Write as _;

use rand::seq::IndexedRandom;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

use crate::corpus::*;
use crate::model::*;
use crate::pick;

const SNIPPET_CHARS: usize = 160;

pub(crate) fn rng_for(seed: u64) -> ChaCha8Rng {
    ChaCha8Rng::seed_from_u64(seed)
}

/// The name a body greets: the first recipient's first name.
pub(crate) fn recipient_first<'a>(contacts: &'a [Contact], to: &[ContactId]) -> &'a str {
    to.first()
        .map(|id| contacts[id.index()].first_name())
        .unwrap_or("there")
}

/// The first paragraph, as plain text.
pub(crate) fn opening(rng: &mut ChaCha8Rng, category: Category, to_first: &str) -> String {
    match category {
        Category::Personal => {
            let greeting = pick(rng, GREETINGS);
            let count = rng.random_range(1..=2);
            format!("{greeting} {to_first}, {}", sentences(rng, count))
        }
        Category::Newsletter => format!(
            "This week: {}. {}",
            pick(rng, TOPICS),
            pick(rng, NEWSLETTER_SENTENCES)
        ),
        Category::CodeReview => format!(
            "{} commented on this pull request: {}",
            pick(rng, FIRST_NAMES),
            pick(rng, REVIEW_COMMENTS)
        ),
        Category::Calendar => format!(
            "{to_first}, you have been invited to {}. Please respond by the end of the week.",
            pick(rng, EVENTS)
        ),
        Category::Receipt => format!(
            "Thanks for your order, {to_first}. Here is your receipt for order #{}.",
            rng.random_range(10_000..100_000)
        ),
        Category::Shipping => format!(
            "Good news, {to_first}: your parcel is on its way and should arrive within {} days.",
            rng.random_range(1..=5)
        ),
        Category::Security => "We noticed a new sign-in to your account from Firefox on Linux. \
             If this was you, you can ignore this message."
            .to_owned(),
        Category::Spam => "Dear valued customer, we are pleased to inform you that you have \
             been selected for an EXCLUSIVE reward!!!"
            .to_owned(),
    }
}

/// The opening cut to fit a list row, at a word boundary.
pub(crate) fn snippet(opening: &str) -> String {
    if opening.chars().count() <= SNIPPET_CHARS {
        return opening.to_owned();
    }
    let cut: String = opening.chars().take(SNIPPET_CHARS).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end())
}

pub(crate) fn render(store: &MailStore, msg: &Message) -> String {
    let mut rng = rng_for(msg.body_seed);
    let to_first = recipient_first(store.contacts(), &msg.to);
    let mut out = opening(&mut rng, msg.category, to_first);
    let markdown = msg.format == BodyFormat::Markdown;
    let rng = &mut rng;

    match msg.category {
        Category::Personal => {
            let paragraphs = if rng.random_ratio(1, 25) {
                rng.random_range(15..=25)
            } else {
                rng.random_range(0..=4)
            };
            for _ in 0..paragraphs {
                let count = rng.random_range(1..=4);
                let _ = write!(out, "\n\n{}", sentences(rng, count));
            }
            if markdown && rng.random_ratio(1, 2) {
                out.push_str("\n\n**Next steps**\n");
                for item in *pick(rng, MARKDOWN_LISTS) {
                    let _ = write!(out, "\n- {item}");
                }
            }
            let _ = write!(
                out,
                "\n\n{}\n{}",
                pick(rng, SIGNOFFS),
                store.contact(msg.from).first_name()
            );
        }
        Category::Newsletter => {
            let domain = email_domain(&store.contact(msg.from).email);
            for _ in 0..rng.random_range(3..=5) {
                let heading = pick(rng, NEWSLETTER_HEADINGS);
                let sentence = pick(rng, NEWSLETTER_SENTENCES);
                let issue = rng.random_range(1..400);
                if markdown {
                    let _ = write!(
                        out,
                        "\n\n## {heading}\n\n{sentence} [Read more](https://{domain}/p/{issue})"
                    );
                } else {
                    let _ = write!(
                        out,
                        "\n\n{}\n{sentence}\nhttps://{domain}/p/{issue}",
                        heading.to_uppercase()
                    );
                }
            }
            let _ = write!(
                out,
                "\n\n---\nYou're receiving this because you subscribed. \
                 Unsubscribe: https://{domain}/unsubscribe"
            );
        }
        Category::CodeReview => {
            let _ = write!(
                out,
                "\n\nReply to this email directly or view it on the web:\n\
                 https://forge.example/{}/pull/{}",
                pick(rng, REPOS),
                rng.random_range(1..2000)
            );
        }
        Category::Calendar => {
            let _ = write!(
                out,
                "\n\nWhen: {}:00, {} minutes\nWhere: Video call (link in the invitation)\n\
                 Who: you and {} others\n\nGoing? Yes / Maybe / No",
                rng.random_range(8..18),
                pick(rng, &[15, 30, 45, 60]),
                rng.random_range(1..12)
            );
        }
        Category::Receipt => {
            let mut total = 0;
            out.push('\n');
            for _ in 0..rng.random_range(1..=4) {
                let (item, cents) = *pick(rng, RECEIPT_ITEMS);
                total += cents;
                let _ = write!(out, "\n{item:<32} {}", euros(cents));
            }
            let _ = write!(out, "\n{:<32} {}", "Total", euros(total));
        }
        Category::Shipping => {
            let _ = write!(
                out,
                "\n\nTracking number: PX{}\nTrack it: https://parcel.example/t/PX{0}",
                rng.random_range(100_000_000u64..1_000_000_000)
            );
        }
        Category::Security => {
            out.push_str(
                "\n\nIf this wasn't you, change your password and revoke the session \
                 from your account settings.",
            );
        }
        Category::Spam => {
            out.push_str("\n\nCLICK HERE to claim before it EXPIRES: https://prizes.example/claim");
        }
    }

    if let Some(prev) = msg.in_reply_to.map(|id| store.message(id)) {
        let _ = write!(
            out,
            "\n\nOn {}, {} wrote:",
            prev.received_at.strftime("%a %-d %b %Y at %H:%M"),
            store.contact(prev.from).name
        );
        for line in prev.snippet.lines() {
            let _ = write!(out, "\n> {line}");
        }
    }
    out
}

/// `count` different sentences, joined into a paragraph.
fn sentences(rng: &mut ChaCha8Rng, count: usize) -> String {
    PERSON_SENTENCES
        .choose_multiple(rng, count)
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

fn euros(cents: u32) -> String {
    format!("€{}.{:02}", cents / 100, cents % 100)
}

fn email_domain(email: &str) -> &str {
    email.rsplit_once('@').map_or(email, |(_, domain)| domain)
}
