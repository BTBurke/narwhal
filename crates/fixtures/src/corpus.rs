//! Word banks for the generator. Every domain is a reserved `.example` name
//! (RFC 2606), so no address or handle belongs to a real person.

/// People whose names stress text layout: scripts, diacritics, length,
/// emoji. Each is used once, with an ASCII local part for the address.
pub(crate) const SPECIAL_PEOPLE: &[(&str, &str)] = &[
    ("李伟", "li.wei"),
    ("田中 美咲", "misaki.tanaka"),
    ("Ольга Петрова", "olga.petrova"),
    ("Σοφία Παπαδοπούλου", "sofia.papadopoulou"),
    ("محمد العلي", "mohammed.alali"),
    ("김지은", "jieun.kim"),
    ("ज़ोया मल्होत्रा", "zoya.malhotra"),
    ("Siobhán Ní Bhriain", "siobhan.nibhriain"),
    ("Oluwaseun Adébáyọ̀", "seun.adebayo"),
    ("José María Álvarez-Muñoz", "jm.alvarez"),
    ("Zoë Ångström", "zoe.angstrom"),
    ("Bartholomew Featherstonehaugh-Worthington III", "bart.fw"),
    ("Dr. Nkechi Eze-Uzoma (she/her)", "nkechi"),
    ("Sam 🚀 Okoye", "sam.okoye"),
];

pub(crate) const FIRST_NAMES: &[&str] = &[
    "Maya", "Jonah", "Priya", "Tomás", "Ingrid", "Kwame", "Lucía", "Mei", "Arjun", "Fatima",
    "Noah", "Zoë", "Hiroshi", "Amara", "Elias", "Sofia", "Dmitri", "Leila", "Oskar", "Nia",
    "Mateo", "Freya", "Ravi", "Chloé", "Kenji", "Yara", "Felix", "Aisha", "Bruno", "Saoirse",
    "Tariq", "Hana", "Luca", "Inès", "Omar", "Astrid", "Diego", "Keiko", "Malik", "Elif", "Rosa",
    "Theo",
];

pub(crate) const LAST_NAMES: &[&str] = &[
    "Okafor",
    "Lindqvist",
    "Raman",
    "García",
    "Nakamura",
    "Haddad",
    "Schmidt",
    "Moreau",
    "Petrov",
    "Ferreira",
    "Kowalski",
    "Mensah",
    "O'Brien",
    "Novak",
    "Takahashi",
    "Rossi",
    "Andersen",
    "Kaur",
    "Duarte",
    "Yılmaz",
    "van der Berg",
    "Østergaard",
    "Nguyễn",
    "Svensson",
    "Abara",
    "Castellanos-Whitfield",
];

pub(crate) const PERSON_DOMAINS: &[&str] = &[
    "fastmail.example",
    "proton.example",
    "example.com",
    "example.org",
    "studio.example",
    "uni.example",
    "co-op.example",
];

/// (name, address, design folder?) — false files under Newsletters/Tech.
pub(crate) const NEWSLETTERS: &[(&str, &str, bool)] = &[
    ("Rust Digest", "digest@rust-digest.example", false),
    (
        "Atmosphere Weekly",
        "hello@atmosphere-weekly.example",
        false,
    ),
    ("Protocol Notes", "notes@protocol.example", false),
    ("Compiler Corner", "issues@compiler-corner.example", false),
    ("Small Web Dispatch", "dispatch@smallweb.example", false),
    ("Type & Grid", "letters@typeandgrid.example", true),
    ("The Layout Letter", "editor@layoutletter.example", true),
    ("Colour Theory Weekly", "weekly@colour.example", true),
    ("Interface Journal", "journal@interface.example", true),
    ("Pixel Push", "push@pixelpush.example", true),
];

pub(crate) const FORGE: (&str, &str) = ("Forge", "notifications@forge.example");
pub(crate) const CALENDAR: (&str, &str) = ("Calendar", "calendar@calendar.example");
pub(crate) const RECEIPTS: &[(&str, &str)] = &[
    ("Corner Bookshop", "orders@bookshop.example"),
    ("Fresh Market", "receipts@freshmarket.example"),
    ("RailPass", "tickets@rail.example"),
    ("Cloud Hosting Billing", "billing@hosting.example"),
];
pub(crate) const SHIPPING: (&str, &str) = ("Parcel Tracking", "track@parcel.example");
pub(crate) const SECURITY: (&str, &str) = ("Account Security", "security@pds.example");
pub(crate) const SPAMMERS: &[(&str, &str)] = &[
    ("Prize Department", "winner@prizes.example"),
    ("IT Helpdesk", "helpdesk@acc0unt-verify.example"),
    ("Crypto Opportunities", "invest@moon.example"),
    ("Ⓢⓟⓔⓒⓘⓐⓛ Ⓞⓕⓕⓔⓡ", "deals@offers.example"),
];

pub(crate) const TOPICS: &[&str] = &[
    "the lexicon schema",
    "the PDS migration",
    "the Q1 roadmap",
    "the garden plan",
    "relay costs",
    "handle verification",
    "the onboarding flow",
    "the Lisbon trip",
    "the Kyoto photos",
    "tax documents",
    "the design review",
    "the conference talk",
    "label moderation",
    "the Donaudampfschifffahrtsgesellschaft invoice",
    "カレンダー同期",
    "the 🌱 community garden",
    "backups",
    "the new office",
    "birthday plans",
    "the feed generator",
];

pub(crate) const PERSON_SUBJECTS: &[&str] = &[
    "Quick question about {t}",
    "Notes from today's call on {t}",
    "{T}: draft for review",
    "Thoughts on {t}?",
    "Lunch next week?",
    "Can we move our 1:1?",
    "Follow-up: {t}",
    "FYI: {t}",
    "🎉 We shipped {t}!",
    "Photos!",
    "Rescheduling {t}",
    "Feedback wanted: {t}",
    "Updated numbers for {t}",
    "A very long subject line that keeps going because someone wanted to explain everything about {t} up front instead of in the body",
    "{T}",
];

pub(crate) const GREETINGS: &[&str] = &["Hi", "Hey", "Hello", "Morning", "Dear"];
pub(crate) const SIGNOFFS: &[&str] = &["Thanks,", "Cheers,", "Best,", "Talk soon,", "Warmly,", "—"];

pub(crate) const PERSON_SENTENCES: &[&str] = &[
    "Hope your week is going well.",
    "I had a look at this last night and I think we're close.",
    "Can you take a pass before Thursday?",
    "No rush on this, just wanted it on your radar.",
    "I've attached the latest version, with the changes we talked about.",
    "Let me know if the numbers look off to you.",
    "The short version: it works, but it's slower than we'd like.",
    "We could also just ship it and see what people say.",
    "I'm around all afternoon if a call is easier.",
    "Sorry for the slow reply, it's been a week.",
    "Does Tuesday at 10 still work for everyone?",
    "I spoke to the team and they're on board.",
    "One thing I'm not sure about is how this behaves offline.",
    "Here's the link I mentioned: https://docs.example.com/shared/2026/planning/very/deeply/nested/path/to/a/document-with-a-long-name?view=comments&highlight=section-4",
    "Looks great 🚀🎉",
    "Thanks again for organising this!",
    "I'll send the final figures once the invoices are in.",
    "Läuft alles gut bei euch?",
    "この件について明日話しましょう。",
    "Спасибо за быстрый ответ!",
    "Ναι, το είδα, ευχαριστώ.",
    "شكرا جزيلا على المساعدة.",
    "Merci, c'est parfait.",
    "We should write this down somewhere so we don't have this conversation again in six months.",
    "Supercalifragilisticexpialidocious is still the longest word I can spell without checking.",
    "The deadline moved, so we have an extra week.",
    "I think the second option is cleaner, but I could be persuaded.",
    "Quick reminder that the office is closed on Friday.",
];

pub(crate) const MARKDOWN_LISTS: &[&[&str]] = &[
    &[
        "Review the draft",
        "Update the **timeline**",
        "Send it to the group",
    ],
    &[
        "Pros: simpler, faster",
        "Cons: no offline support",
        "Open question: `migration` path",
    ],
    &[
        "Flights booked ✈️",
        "Hotel: still waiting",
        "Need: adapters, sunscreen",
    ],
];

pub(crate) const NEWSLETTER_HEADINGS: &[&str] = &[
    "What we're reading",
    "Tools of the week",
    "Deep dive",
    "From the community",
    "Release notes",
    "Quick links",
];

pub(crate) const NEWSLETTER_SENTENCES: &[&str] = &[
    "A thoughtful piece on why defaults matter more than options.",
    "Three new releases worth upgrading to, and one worth skipping.",
    "A reader wrote in with a clever trick for faster builds.",
    "We tried the new grid layout so you don't have to.",
    "An interview with the people behind a small but mighty project.",
    "A long read for the weekend, with excellent diagrams.",
    "Some numbers from the annual survey, with caveats.",
];

pub(crate) const REPOS: &[&str] = &[
    "atmosphere/lexicons",
    "atmosphere/pds",
    "garden/planner",
    "email-client/ui",
];

pub(crate) const PR_TITLES: &[&str] = &[
    "Fix race in sync engine",
    "Add dark theme tokens",
    "Bump wgpu to 30",
    "Refactor the mailbox tree",
    "Handle empty folders",
    "Improve list virtualization",
    "Docs: explain the event log",
];

pub(crate) const REVIEW_COMMENTS: &[&str] = &[
    "Looks good to me, one small nit inline.",
    "Could we add a test for the empty case?",
    "This conflicts with main now, can you rebase?",
    "Approved. Nice cleanup.",
    "I'm not sure this handles the reconnect path.",
];

pub(crate) const EVENTS: &[&str] = &[
    "Design review",
    "1:1",
    "Sprint planning",
    "Dentist",
    "Coffee chat",
    "All-hands",
    "Garden work day",
];

pub(crate) const RECEIPT_ITEMS: &[(&str, u32)] = &[
    ("Notebook (dot grid)", 1450),
    ("Fountain pen ink", 1200),
    ("Oat milk ×2", 520),
    ("Sourdough loaf", 640),
    ("Monthly VPS plan", 1800),
    ("Return ticket Lisbon → Porto", 4390),
    ("Typography handbook", 3200),
];

pub(crate) const SPAM_SUBJECTS: &[&str] = &[
    "YOU HAVE WON!!! Claim your prize now",
    "URGENT: verify your account within 24 hours",
    "Exclusive opportunity 💰💰💰",
    "Re: your invoice is overdue",
];

pub(crate) const ATTACHMENTS: &[(&str, &str)] = &[
    ("Q1-roadmap.pdf", "application/pdf"),
    ("IMG_4821.HEIC", "image/heic"),
    ("photo.jpg", "image/jpeg"),
    ("notes.md", "text/markdown"),
    (
        "budget-2026.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    (
        "very-long-file-name-that-should-truncate-gracefully-in-the-ui-final-v2 (1).docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("lexicon.json", "application/json"),
];

/// Lower-case ASCII for an email local part: strips diacritics we use,
/// drops anything else that isn't ASCII.
pub(crate) fn ascii_slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        let mapped = match c {
            'a'..='z' | '0'..='9' => Some(c),
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => Some('a'),
            'é' | 'è' | 'ê' | 'ë' | 'ễ' => Some('e'),
            'í' | 'ì' | 'î' | 'ï' | 'ı' => Some('i'),
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => Some('o'),
            'ú' | 'ù' | 'û' | 'ü' => Some('u'),
            'ñ' => Some('n'),
            'ç' => Some('c'),
            ' ' | '-' => Some('-'),
            _ => None,
        };
        out.extend(mapped);
    }
    out
}

/// Upper-cases the first character.
pub(crate) fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
