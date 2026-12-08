//! Print the reader view of `.eml` files: headers, stats, view-online link
//! and the Markdown the app renders.
//!
//! `cargo run -p mailbody --example dump -- testdata/*.eml [--summary]`

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let summary = args.iter().any(|a| a == "--summary");
    for path in args.iter().filter(|a| !a.starts_with("--")) {
        let raw = std::fs::read(path)?;
        let (message, reader) = mailbody::reader_from_raw(&raw);
        let (name, addr) = message.from();
        println!("=== {path}");
        println!("Subject: {}", message.subject());
        println!("From: {} <{addr}>", name.unwrap_or_default());
        println!("Date: {:?}", message.date());
        println!("View online: {:?}", reader.view_online);
        println!("Plain part: {}", reader.plain.is_some());
        println!(
            "Stats: {:?} mostly_images={}",
            reader.stats,
            reader.stats.mostly_images()
        );
        for a in message.attachments() {
            println!("Attachment: {} ({}, {} bytes)", a.name, a.mime_type, a.size);
        }
        if !summary {
            match &reader.body {
                mailbody::ReaderBody::Markdown(md) => println!("---\n{md}\n"),
                mailbody::ReaderBody::Plain(p) => println!("--- plain\n{p}\n"),
                mailbody::ReaderBody::Empty => println!("--- (empty)\n"),
            }
        }
    }
    Ok(())
}
