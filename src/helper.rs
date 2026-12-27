//! `splash-task-manager-helper term|kill PID:START…`: runs as root through
//! pkexec, after polkit asked, and ends processes. START is when each began:
//! a number that went to another process in the meantime is left alone.

#[path = "end.rs"]
mod end;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let force = match args.first().map(String::as_str) {
        Some("term") => false,
        Some("kill") => true,
        _ => fail("term or kill?"),
    };
    let Some(all) = args[1..].iter().map(|a| end::Target::parse(a)).collect::<Option<Vec<_>>>() else { fail("PID:START") };
    for t in all {
        if let Err(e) = end::signal(t, force) {
            fail(&format!("{}: {e}", t.pid));
        }
    }
}

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1)
}
