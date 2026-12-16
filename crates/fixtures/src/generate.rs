//! Builds a [`MailStore`] from a seed.
//!
//! Determinism: one ChaCha8 RNG drives everything, every distribution is
//! integer-based (float `ln`/`exp` can differ by an ulp between platforms'
//! libm), and nothing iterates a hash map.

use std::collections::BTreeSet;

use jiff::Timestamp;
use rand::seq::IndexedRandom;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

use crate::body;
use crate::corpus::*;
use crate::model::*;
use crate::pick;

/// 2026-12-07T09:00:00Z: the default "now", so the same seed gives the same
/// store (and the same relative dates) whenever it runs.
pub const DEFAULT_NOW: i64 = 1_796_634_000;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

const PEOPLE: usize = 220;
const DRAFTS: usize = 12;

#[derive(Clone, Debug)]
pub struct GenerateOptions {
    pub seed: u64,
    /// Generation stops at the first thread that reaches this many messages,
    /// then adds a few drafts, so the total is slightly above it.
    pub message_count: usize,
    /// How far back the oldest mail goes.
    pub span_days: u32,
    pub now: Timestamp,
}

impl Default for GenerateOptions {
    fn default() -> Self {
        Self {
            seed: 0x5EED,
            message_count: 50_000,
            span_days: 730,
            now: Timestamp::from_second(DEFAULT_NOW).expect("valid timestamp"),
        }
    }
}

/// An empty mailbox: the standard folders and the account's own contact, no
/// messages. The account projection fills it from the local store, adopting
/// the folders that have a role.
pub fn empty() -> MailStore {
    let me = ContactId(0);
    let folders = [
        ("Inbox", MailboxRole::Inbox),
        ("Drafts", MailboxRole::Drafts),
        ("Sent", MailboxRole::Sent),
        ("Archive", MailboxRole::Archive),
        ("Spam", MailboxRole::Spam),
        ("Trash", MailboxRole::Trash),
    ];
    let mailboxes = folders
        .into_iter()
        .enumerate()
        .map(|(i, (name, role))| Mailbox {
            id: MailboxId(i as u32),
            parent: None,
            name: name.to_owned(),
            role: Some(role),
            total: 0,
            unread: 0,
        })
        .collect();
    let contact = Contact {
        id: me,
        name: "You".to_owned(),
        email: "me@example.invalid".to_owned(),
        kind: ContactKind::Me,
        atproto: None,
    };
    MailStore::new(
        Timestamp::now(),
        me,
        mailboxes,
        vec![contact],
        Vec::new(),
        Vec::new(),
    )
}

/// Generates a mailbox. The same options always give an equal store.
pub fn generate(options: &GenerateOptions) -> MailStore {
    let mut g = Generator::new(options);
    while g.messages.len() < options.message_count {
        let start = g.thread_start();
        match g.rng.random_range(0..100) {
            // Person threads are long and half of each is mine, so a low
            // share of threads keeps Sent near a fifth of all mail.
            0..30 => g.person_thread(start),
            30..60 => g.newsletter(start),
            60..96 => g.automated(start),
            _ => g.spam(start),
        }
    }
    g.drafts();
    MailStore::new(
        options.now,
        ContactId(0),
        g.mailboxes,
        g.contacts,
        g.threads,
        g.messages,
    )
}

/// Folders as paths, parents first. A mailbox's id is its index here.
const FOLDERS: &[(&str, Option<MailboxRole>)] = &[
    ("Inbox", Some(MailboxRole::Inbox)),
    ("Drafts", Some(MailboxRole::Drafts)),
    ("Sent", Some(MailboxRole::Sent)),
    ("Archive", Some(MailboxRole::Archive)),
    ("Spam", Some(MailboxRole::Spam)),
    ("Trash", Some(MailboxRole::Trash)),
    ("Projects", None),
    ("Projects/Atmosphere", None),
    ("Projects/Atmosphere/Lexicons", None),
    ("Projects/Garden", None),
    ("Family", None),
    ("Travel", None),
    ("Travel/Kyoto 2025", None),
    ("Travel/Lisbon 2026", None),
    ("Receipts", None),
    ("Newsletters", None),
    ("Newsletters/Design", None),
    ("Newsletters/Tech", None),
    ("Notifications", None),
    ("Notifications/Calendar", None),
    ("Notifications/Forge", None),
    ("Old stuff", None),
    ("Old stuff/2024", None),
    ("Old stuff/2024/Taxes", None),
];

/// Where person threads go once they leave the inbox.
const PERSON_FOLDERS: &[&str] = &[
    "Projects/Atmosphere",
    "Projects/Atmosphere/Lexicons",
    "Projects/Garden",
    "Family",
    "Travel/Kyoto 2025",
    "Travel/Lisbon 2026",
];

fn folder(path: &str) -> MailboxId {
    let index = FOLDERS
        .iter()
        .position(|(p, _)| *p == path)
        .unwrap_or_else(|| panic!("unknown folder {path}"));
    MailboxId(index as u32)
}

fn build_mailboxes() -> Vec<Mailbox> {
    FOLDERS
        .iter()
        .enumerate()
        .map(|(i, (path, role))| {
            let (parent, name) = match path.rsplit_once('/') {
                Some((parent, name)) => (Some(folder(parent)), name),
                None => (None, *path),
            };
            Mailbox {
                id: MailboxId(i as u32),
                parent,
                name: name.to_owned(),
                role: *role,
                total: 0,
                unread: 0,
            }
        })
        .collect()
}

struct NewMessage {
    thread: ThreadId,
    mailbox: MailboxId,
    from: ContactId,
    to: Vec<ContactId>,
    cc: Vec<ContactId>,
    subject: String,
    at: i64,
    category: Category,
    format: BodyFormat,
    attachments: Vec<Attachment>,
    in_reply_to: Option<MessageId>,
    draft: bool,
}

struct Generator {
    rng: ChaCha8Rng,
    now: i64,
    span: i64,
    mailboxes: Vec<Mailbox>,
    contacts: Vec<Contact>,
    threads: Vec<Thread>,
    messages: Vec<Message>,
    me: ContactId,
    people: Vec<ContactId>,
    newsletters: Vec<(ContactId, MailboxId)>,
    forge: ContactId,
    calendar: ContactId,
    receipts: Vec<ContactId>,
    shipping: ContactId,
    security: ContactId,
    spammers: Vec<ContactId>,
}

impl Generator {
    fn new(options: &GenerateOptions) -> Self {
        let mut g = Self {
            rng: ChaCha8Rng::seed_from_u64(options.seed),
            now: options.now.as_second(),
            span: i64::from(options.span_days) * DAY,
            mailboxes: build_mailboxes(),
            contacts: Vec::new(),
            threads: Vec::new(),
            messages: Vec::new(),
            me: ContactId(0),
            people: Vec::new(),
            newsletters: Vec::new(),
            forge: ContactId(0),
            calendar: ContactId(0),
            receipts: Vec::new(),
            shipping: ContactId(0),
            security: ContactId(0),
            spammers: Vec::new(),
        };
        g.make_contacts();
        g
    }

    // --- contacts -------------------------------------------------------

    fn add_contact(
        &mut self,
        name: &str,
        email: String,
        kind: ContactKind,
        atproto: bool,
    ) -> ContactId {
        let id = ContactId(self.contacts.len() as u32);
        let atproto = atproto.then(|| {
            let (local, domain) = email.split_once('@').unwrap_or((&email, "pds.example"));
            // Either a handle on a shared PDS, or one under the email domain.
            let handle = if self.rng.random_ratio(1, 2) {
                format!("{}.pds.example", local.replace('.', "-"))
            } else {
                let first = local.split('.').next().unwrap_or(local);
                format!("{first}.{domain}")
            };
            AtprotoIdentity {
                handle,
                did: self.did(),
                avatar_hue: self.rng.random_range(0..360),
            }
        });
        self.contacts.push(Contact {
            id,
            name: name.to_owned(),
            email,
            kind,
            atproto,
        });
        id
    }

    fn did(&mut self) -> String {
        const BASE32: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
        let suffix: String = (0..24)
            .map(|_| char::from(*pick(&mut self.rng, BASE32)))
            .collect();
        format!("did:plc:{suffix}")
    }

    fn make_contacts(&mut self) {
        self.me = self.add_contact(
            "Avery Quinn",
            "avery@quinn.example".to_owned(),
            ContactKind::Me,
            true,
        );

        let mut emails = BTreeSet::new();
        for i in 0..PEOPLE {
            let (name, local) = match SPECIAL_PEOPLE.get(i) {
                Some((name, local)) => ((*name).to_owned(), (*local).to_owned()),
                None => {
                    let first = pick(&mut self.rng, FIRST_NAMES);
                    let last = pick(&mut self.rng, LAST_NAMES);
                    let local = format!("{}.{}", ascii_slug(first), ascii_slug(last));
                    (format!("{first} {last}"), local)
                }
            };
            let domain = pick(&mut self.rng, PERSON_DOMAINS);
            let mut email = format!("{local}@{domain}");
            let mut n = 2;
            while !emails.insert(email.clone()) {
                email = format!("{local}{n}@{domain}");
                n += 1;
            }
            let atproto = self.rng.random_ratio(2, 5);
            let id = self.add_contact(&name, email, ContactKind::Person, atproto);
            self.people.push(id);
        }

        for (name, email, design) in NEWSLETTERS {
            let atproto = self.rng.random_ratio(1, 3);
            let id = self.add_contact(name, (*email).to_owned(), ContactKind::Newsletter, atproto);
            let folder = folder(if *design {
                "Newsletters/Design"
            } else {
                "Newsletters/Tech"
            });
            self.newsletters.push((id, folder));
        }

        let automated = |g: &mut Self, (name, email): (&str, &str)| {
            g.add_contact(name, email.to_owned(), ContactKind::Automated, false)
        };
        self.forge = automated(self, FORGE);
        self.calendar = automated(self, CALENDAR);
        self.shipping = automated(self, SHIPPING);
        self.security = automated(self, SECURITY);
        for sender in RECEIPTS {
            let id = automated(self, *sender);
            self.receipts.push(id);
        }
        for sender in SPAMMERS {
            let id = automated(self, *sender);
            self.spammers.push(id);
        }
    }

    // --- messages -------------------------------------------------------

    /// Biased towards recent: the minimum of two uniform draws.
    fn thread_start(&mut self) -> i64 {
        let a = self.rng.random_range(0..self.span);
        let b = self.rng.random_range(0..self.span);
        self.now - a.min(b)
    }

    /// Time until the next reply: minutes, hours or days.
    fn gap(&mut self) -> i64 {
        match self.rng.random_range(0..10) {
            0..4 => self.rng.random_range(5 * MINUTE..2 * HOUR),
            4..8 => self.rng.random_range(2 * HOUR..DAY),
            _ => self.rng.random_range(DAY..6 * DAY),
        }
    }

    /// 0, 1, 2… with each step taken with probability num/den.
    fn geometric(&mut self, num: u32, den: u32, max: usize) -> usize {
        let mut n = 0;
        while n < max && self.rng.random_ratio(num, den) {
            n += 1;
        }
        n
    }

    fn new_thread(&mut self, subject: &str) -> ThreadId {
        let id = ThreadId(self.threads.len() as u32);
        self.threads.push(Thread {
            id,
            subject: subject.to_owned(),
            messages: Vec::new(),
        });
        id
    }

    fn seen(&mut self, from_me: bool, category: Category, at: i64) -> bool {
        if from_me {
            return true;
        }
        let age = self.now - at;
        let unread_percent = match category {
            Category::Spam => 60,
            Category::Newsletter if age < 14 * DAY => 60,
            Category::Newsletter => 25,
            _ if age < 3 * DAY => 50,
            _ if age < 30 * DAY => 15,
            _ => 3,
        };
        !self.rng.random_ratio(unread_percent, 100)
    }

    fn attachments(&mut self, percent: u32) -> Vec<Attachment> {
        if !self.rng.random_ratio(percent, 100) {
            return Vec::new();
        }
        (0..self.rng.random_range(1..=3))
            .map(|_| {
                let (name, mime_type) = *pick(&mut self.rng, ATTACHMENTS);
                Attachment {
                    name: name.to_owned(),
                    mime_type: mime_type.to_owned(),
                    size: self.rng.random_range(2_000..12_000_000),
                }
            })
            .collect()
    }

    fn push(&mut self, new: NewMessage) -> MessageId {
        let id = MessageId(self.messages.len() as u32);
        let body_seed = self.rng.random();
        let to_first = body::recipient_first(&self.contacts, &new.to);
        let opening = body::opening(&mut body::rng_for(body_seed), new.category, to_first);
        let from_me = new.from == self.me;
        let seen = new.draft || self.seen(from_me, new.category, new.at);
        let flagged_percent = if new.category == Category::Personal {
            6
        } else {
            2
        };
        let flagged = self.rng.random_ratio(flagged_percent, 100);
        self.messages.push(Message {
            id,
            thread: new.thread,
            mailbox: new.mailbox,
            from: new.from,
            to: new.to,
            cc: new.cc,
            subject: new.subject,
            snippet: body::snippet(&opening),
            received_at: Timestamp::from_second(new.at).expect("timestamp in range"),
            flags: Flags {
                seen,
                flagged,
                answered: false,
                draft: new.draft,
            },
            attachments: new.attachments,
            category: new.category,
            format: new.format,
            in_reply_to: new.in_reply_to,
            body_seed,
        });
        self.threads[new.thread.index()].messages.push(id);
        id
    }

    /// A message from an automated sender or newsletter to me.
    fn single(
        &mut self,
        from: ContactId,
        subject: String,
        mailbox: MailboxId,
        at: i64,
        category: Category,
        attachment_percent: u32,
    ) {
        let format = if category == Category::Newsletter && self.rng.random_ratio(9, 10) {
            BodyFormat::Markdown
        } else {
            BodyFormat::Plain
        };
        let thread = self.new_thread(&subject);
        let attachments = self.attachments(attachment_percent);
        self.push(NewMessage {
            thread,
            mailbox,
            from,
            to: vec![self.me],
            cc: Vec::new(),
            subject,
            at,
            category,
            format,
            attachments,
            in_reply_to: None,
            draft: false,
        });
    }

    /// Recent mail stays in the inbox some of the time.
    fn inbox_or(&mut self, at: i64, recent_days: i64, folder: MailboxId) -> MailboxId {
        if self.now - at < recent_days * DAY && self.rng.random_ratio(1, 2) {
            crate::generate::folder("Inbox")
        } else {
            folder
        }
    }

    fn person_subject(&mut self) -> String {
        let topic = pick(&mut self.rng, TOPICS);
        pick(&mut self.rng, PERSON_SUBJECTS)
            .replace("{t}", topic)
            .replace("{T}", &capitalize(topic))
    }

    fn person_thread(&mut self, start: i64) {
        let count = 1 + self.geometric(1, 3, 3);
        let others: Vec<ContactId> = self
            .people
            .choose_multiple(&mut self.rng, count)
            .copied()
            .collect();
        let mut participants = vec![self.me];
        participants.extend(&others);

        let subject = self.person_subject();
        let thread = self.new_thread(&subject);
        let length = 1 + self.geometric(7, 10, 29);
        let format = if self.rng.random_ratio(35, 100) {
            BodyFormat::Markdown
        } else {
            BodyFormat::Plain
        };

        // Times first: where the thread is filed depends on its last message.
        let mut times = vec![start];
        while times.len() < length {
            let next = times[times.len() - 1] + self.gap();
            if next > self.now {
                break;
            }
            times.push(next);
        }
        let last = times[times.len() - 1];
        let home = if self.now - last < 21 * DAY {
            folder("Inbox")
        } else {
            match self.rng.random_range(0..100) {
                0..55 => folder("Archive"),
                55..85 => folder(pick(&mut self.rng, PERSON_FOLDERS)),
                85..95 => folder("Inbox"),
                _ => folder("Trash"),
            }
        };

        let mut previous: Option<MessageId> = None;
        let mut sender = if self.rng.random_ratio(3, 10) {
            self.me
        } else {
            *pick(&mut self.rng, &others)
        };
        for (i, at) in times.into_iter().enumerate() {
            if i > 0 {
                let candidates: Vec<ContactId> = participants
                    .iter()
                    .copied()
                    .filter(|c| *c != sender)
                    .collect();
                sender = *pick(&mut self.rng, &candidates);
            }
            let mut to: Vec<ContactId> = participants
                .iter()
                .copied()
                .filter(|c| *c != sender)
                .collect();
            let cc = if to.len() > 2 {
                to.split_off(2)
            } else {
                Vec::new()
            };
            let attachments = self.attachments(10);
            let id = self.push(NewMessage {
                thread,
                mailbox: if sender == self.me {
                    folder("Sent")
                } else {
                    home
                },
                from: sender,
                to,
                cc,
                subject: if i == 0 {
                    subject.clone()
                } else {
                    format!("Re: {subject}")
                },
                at,
                category: Category::Personal,
                format,
                attachments,
                in_reply_to: previous,
                draft: false,
            });
            if let Some(prev) = previous
                && sender == self.me
                && self.messages[prev.index()].from != self.me
            {
                self.messages[prev.index()].flags.answered = true;
            }
            previous = Some(id);
        }
    }

    fn newsletter(&mut self, at: i64) {
        let (from, home) = *pick(&mut self.rng, &self.newsletters);
        let topic = capitalize(pick(&mut self.rng, TOPICS));
        let subject = format!("Issue #{}: {topic}", self.rng.random_range(1..400));
        let mailbox = self.inbox_or(at, 14, home);
        self.single(from, subject, mailbox, at, Category::Newsletter, 0);
    }

    fn automated(&mut self, at: i64) {
        match self.rng.random_range(0..100) {
            0..40 => self.code_review(at),
            40..55 => {
                let event = pick(&mut self.rng, EVENTS);
                let day = Timestamp::from_second(at + self.rng.random_range(DAY..14 * DAY))
                    .expect("timestamp in range")
                    .strftime("%a %-d %b")
                    .to_string();
                let subject = format!("Invitation: {event} @ {day}");
                let mailbox = self.inbox_or(at, 7, folder("Notifications/Calendar"));
                self.single(self.calendar, subject, mailbox, at, Category::Calendar, 0);
            }
            55..75 => {
                let from = *pick(&mut self.rng, &self.receipts);
                let name = self.contacts[from.index()].name.clone();
                let subject = format!("Your receipt from {name}");
                let old = self.now - at > 365 * DAY;
                let home = if old && self.rng.random_ratio(1, 5) {
                    folder("Old stuff/2024/Taxes")
                } else {
                    folder("Receipts")
                };
                let mailbox = self.inbox_or(at, 7, home);
                self.single(from, subject, mailbox, at, Category::Receipt, 60);
            }
            75..90 => {
                let subject = if self.rng.random_ratio(1, 2) {
                    "Your parcel is on its way 📦".to_owned()
                } else {
                    format!(
                        "Delivered: order #{}",
                        self.rng.random_range(10_000..100_000)
                    )
                };
                let mailbox = self.inbox_or(at, 7, folder("Archive"));
                self.single(self.shipping, subject, mailbox, at, Category::Shipping, 0);
            }
            _ => {
                let mailbox = self.inbox_or(at, 7, folder("Archive"));
                let subject = "New sign-in to your account".to_owned();
                self.single(self.security, subject, mailbox, at, Category::Security, 0);
            }
        }
    }

    /// A pull request: an opening notification and a few follow-ups.
    fn code_review(&mut self, start: i64) {
        let repo = pick(&mut self.rng, REPOS);
        let title = pick(&mut self.rng, PR_TITLES);
        let subject = format!("[{repo}] {title} (#{})", self.rng.random_range(1..2000));
        let thread = self.new_thread(&subject);
        let mailbox = self.inbox_or(start, 7, folder("Notifications/Forge"));
        let mut at = start;
        let mut previous = None;
        for i in 0..1 + self.geometric(1, 2, 3) {
            if i > 0 {
                at += self.gap();
                if at > self.now {
                    break;
                }
            }
            previous = Some(self.push(NewMessage {
                thread,
                mailbox,
                from: self.forge,
                to: vec![self.me],
                cc: Vec::new(),
                subject: if i == 0 {
                    subject.clone()
                } else {
                    format!("Re: {subject}")
                },
                at,
                category: Category::CodeReview,
                format: BodyFormat::Plain,
                attachments: Vec::new(),
                in_reply_to: previous,
                draft: false,
            }));
        }
    }

    fn spam(&mut self, at: i64) {
        let from = *pick(&mut self.rng, &self.spammers);
        let subject = (*pick(&mut self.rng, SPAM_SUBJECTS)).to_owned();
        self.single(from, subject, folder("Spam"), at, Category::Spam, 5);
    }

    fn drafts(&mut self) {
        for _ in 0..DRAFTS {
            let to = *pick(&mut self.rng, &self.people);
            let subject = self.person_subject();
            let thread = self.new_thread(&subject);
            let at = self.now - self.rng.random_range(0..10 * DAY);
            self.push(NewMessage {
                thread,
                mailbox: folder("Drafts"),
                from: self.me,
                to: vec![to],
                cc: Vec::new(),
                subject,
                at,
                category: Category::Personal,
                format: BodyFormat::Markdown,
                attachments: Vec::new(),
                in_reply_to: None,
                draft: true,
            });
        }
    }
}

/// Append about `count` empty folders as a deep tree, parents first: clients,
/// their projects, and years and quarters under some, with a few very long
/// names. For trying folder lists at scale (`MAIL_SYNTHETIC_FOLDERS`).
pub fn add_folder_tree(store: &mut MailStore, count: usize) {
    const CLIENTS: &[&str] = &[
        "Acme",
        "Globex",
        "Initech",
        "Umbrella",
        "Hooli",
        "Stark Industries",
        "Wayne Enterprises",
        "Cyberdyne",
        "Soylent",
        "Tyrell",
    ];
    const PROJECTS: &[&str] = &[
        "Website",
        "Billing",
        "Onboarding",
        "Support",
        "A project with a remarkably long name that will not fit in a menu",
        "Migration",
        "Hiring",
        "Legal",
    ];
    let mut added = 0;
    let root = store.add_mailbox(None, "Clients", None);
    added += 1;
    'outer: for round in 0.. {
        for client in CLIENTS {
            if added >= count {
                break 'outer;
            }
            let name = if round == 0 {
                (*client).to_owned()
            } else {
                format!("{client} {}", round + 1)
            };
            let client = store.add_mailbox(Some(root), &name, None);
            added += 1;
            for (i, project) in PROJECTS.iter().enumerate() {
                if added >= count {
                    break 'outer;
                }
                let project = store.add_mailbox(Some(client), project, None);
                added += 1;
                if i % 3 == 0 {
                    for year in ["2025", "2026"] {
                        if added >= count {
                            break 'outer;
                        }
                        let year = store.add_mailbox(Some(project), year, None);
                        added += 1;
                        for quarter in ["Q1", "Q2", "Q3", "Q4"] {
                            if added >= count {
                                break 'outer;
                            }
                            store.add_mailbox(Some(year), quarter, None);
                            added += 1;
                        }
                    }
                }
            }
        }
    }
}
