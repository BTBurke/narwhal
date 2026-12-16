use mailcache::{QueryWarning, TextField, parse_query};

#[test]
fn every_operator_parses() {
    let parsed = parse_query(
        "from:Alice to:bob subject:\"Road Map\" has:attachment in:Projects/Atmosphere \
         is:unread before:2026-12-01 after:2025-01-02",
    );
    assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
    let query = parsed.query;
    assert_eq!(query.terms.len(), 3);
    assert_eq!(query.terms[0].text, "Alice");
    assert_eq!(query.terms[0].field, Some(TextField::From));
    assert_eq!(query.terms[1].text, "bob");
    assert_eq!(query.terms[1].field, Some(TextField::To));
    assert_eq!(query.terms[2].text, "Road Map");
    assert_eq!(query.terms[2].field, Some(TextField::Subject));
    assert!(query.terms[2].phrase);
    assert!(query.filters.has_attachment);
    assert_eq!(
        query.filters.folders,
        vec!["Projects/Atmosphere".to_owned()]
    );
    assert!(query.filters.is_unread);
    assert!(!query.filters.is_read);
    assert!(!query.filters.is_flagged);
    assert_eq!(query.filters.before.as_deref(), Some("2026-12-01"));
    assert_eq!(query.filters.after.as_deref(), Some("2025-01-02"));
}

#[test]
fn read_flagged_and_starred() {
    let read = parse_query("is:read").query;
    assert!(read.filters.is_read && !read.filters.is_unread && !read.filters.is_flagged);
    let flagged = parse_query("is:flagged").query;
    assert!(flagged.filters.is_flagged);
    let starred = parse_query("is:starred").query;
    assert!(starred.filters.is_flagged);
}

#[test]
fn quotes_and_prefix_on_the_last_term() {
    let parsed = parse_query("hello world");
    let terms = parsed.query.terms;
    assert_eq!(terms.len(), 2);
    assert!(!terms[0].prefix, "only the last term is a prefix");
    assert!(terms[1].prefix);
    assert!(!terms[1].phrase);

    let parsed = parse_query("hello \"big world\"");
    let terms = parsed.query.terms;
    assert_eq!(terms[0].text, "hello");
    assert!(!terms[0].prefix);
    assert_eq!(terms[1].text, "big world");
    assert!(terms[1].phrase);
    assert!(!terms[1].prefix);

    let parsed = parse_query("subject:\"big world\" next");
    assert_eq!(parsed.query.terms[0].text, "big world");
    assert!(parsed.query.terms[0].phrase);
    assert_eq!(parsed.query.terms[0].field, Some(TextField::Subject));
    assert!(parsed.query.terms[1].prefix);

    let parsed = parse_query("say \"a \\\"quote\\\" here\"");
    assert_eq!(parsed.query.terms[1].text, "a \"quote\" here");
    assert!(parsed.query.terms[1].phrase);
}

#[test]
fn negation_excludes_terms_and_phrases() {
    let parsed = parse_query("mail -spam -\"bad words\"");
    let terms = parsed.query.terms;
    assert_eq!(terms.len(), 3);
    assert!(!terms[0].negated);
    assert!(terms[1].negated);
    assert_eq!(terms[1].text, "spam");
    assert!(terms[2].negated);
    assert_eq!(terms[2].text, "bad words");
    assert!(terms[2].phrase);
}

#[test]
fn unknown_operators_are_plain_terms() {
    let parsed = parse_query("foo:bar http://example.com/path");
    assert!(parsed.warnings.is_empty());
    let terms = parsed.query.terms;
    assert_eq!(terms.len(), 2);
    assert_eq!(terms[0].text, "foo:bar");
    assert_eq!(terms[0].field, None);
    assert_eq!(terms[1].text, "http://example.com/path");
    assert_eq!(terms[1].field, None);
    assert!(parsed.query.filters == Default::default());
}

#[test]
fn unknown_is_and_has_values_are_plain_terms() {
    let parsed = parse_query("has:xyz is:some-label");
    assert_eq!(parsed.query.terms.len(), 2);
    assert_eq!(parsed.query.terms[0].text, "has:xyz");
    assert_eq!(parsed.query.terms[1].text, "is:some-label");
    assert!(!parsed.query.filters.has_attachment);
    assert!(!parsed.query.filters.is_unread);
}

#[test]
fn malformed_dates_are_ignored_with_a_warning() {
    let parsed = parse_query("before:2026-02-30 after:not-a-date rose");
    assert_eq!(parsed.warnings.len(), 2);
    assert!(matches!(
        &parsed.warnings[0],
        QueryWarning::BadDate { operator, value }
            if operator == "before" && value == "2026-02-30"
    ));
    assert!(matches!(
        &parsed.warnings[1],
        QueryWarning::BadDate { operator, value }
            if operator == "after" && value == "not-a-date"
    ));
    assert!(parsed.warnings[0].to_string().contains("2026-02-30"));
    assert_eq!(parsed.query.filters.before, None);
    assert_eq!(parsed.query.filters.after, None);
    assert_eq!(parsed.query.terms.len(), 1);
    assert_eq!(parsed.query.terms[0].text, "rose");
}

#[test]
fn leap_days_and_month_lengths() {
    let ok = parse_query("before:2024-02-29 after:2026-12-31");
    assert!(ok.warnings.is_empty());
    let bad = parse_query("before:2025-02-29 after:2026-04-31 before:2026-00-10");
    assert_eq!(bad.warnings.len(), 3);
    assert_eq!(bad.query.filters.before, None);
    assert_eq!(bad.query.filters.after, None);
}

#[test]
fn mixed_case_operators() {
    let parsed = parse_query(
        "FROM:Alice TO:Bob SUBJECT:Roadmap HAS:Attachment IN:Inbox IS:UNREAD \
         BEFORE:2026-12-01 AFTER:2026-01-01",
    );
    assert!(parsed.warnings.is_empty());
    let query = parsed.query;
    assert_eq!(query.terms[0].field, Some(TextField::From));
    assert_eq!(query.terms[1].field, Some(TextField::To));
    assert_eq!(query.terms[2].field, Some(TextField::Subject));
    assert!(query.filters.has_attachment);
    assert_eq!(query.filters.folders, vec!["Inbox".to_owned()]);
    assert!(query.filters.is_unread);
    assert_eq!(query.filters.before.as_deref(), Some("2026-12-01"));
    assert_eq!(query.filters.after.as_deref(), Some("2026-01-01"));

    let starred = parse_query("IS:STARRED").query;
    assert!(starred.filters.is_flagged);
}

#[test]
fn an_empty_known_operator_is_not_a_term() {
    let parsed = parse_query("from: hello");
    assert_eq!(parsed.query.terms.len(), 1);
    assert_eq!(parsed.query.terms[0].text, "hello");
    assert!(parsed.query.terms[0].prefix);
}
