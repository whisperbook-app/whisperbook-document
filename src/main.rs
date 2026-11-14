use std::io::{Read, Write};
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
fn run() -> whisperbook_document::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["describe"] {
        println!("{}", whisperbook_document::describe());
        return Ok(());
    }
    if args.len() != 3 || args[0] != "execute" || args[1] != "--store" {
        return Err(whisperbook_document::Error::invalid(
            "usage: whisperbook-document describe | execute --store PATH",
        ));
    }
    let mut input = String::new();
    std::io::stdin()
        .take((whisperbook_document::store::MAX_BYTES + 1) as u64)
        .read_to_string(&mut input)?;
    let output = whisperbook_document::execute_json(&input, &args[2])?;
    std::io::stdout().write_all(output.as_bytes())?;
    Ok(())
}
