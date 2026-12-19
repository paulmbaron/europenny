//! The `europenny` binary. Subcommands live in one module per crate so that
//! work on the facts side and the bank side does not collide.

mod cmd_bank;
mod cmd_facts;
mod cmd_index;
mod cmd_intake;
mod cmd_mcp;
mod cmd_session;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("facts") => cmd_facts::run(&args[1..]),
        Some("bank") => cmd_bank::run(&args[1..]),
        Some("intake") => cmd_intake::run(&args[1..]),
        Some("index") => cmd_index::run(&args[1..]),
        Some("mcp") => cmd_mcp::run(&args[1..]),
        Some("digest") => cmd_intake::run_digest(&args[1..]),
        Some("session") => cmd_session::run(&args[1..]),
        Some("decisions") => cmd_session::run_decisions(&args[1..]),
        Some("projects") => cmd_session::run_projects(&args[1..]),
        Some("project") => cmd_session::run_project(&args[1..]),
        _ => {
            eprintln!(
                "usage: europenny <facts|bank|intake|index|digest|session|decisions|projects|project|mcp> ..."
            );
            2
        }
    };
    std::process::exit(code);
}
