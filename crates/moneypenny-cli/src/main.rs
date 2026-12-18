//! The `moneypenny` binary. Subcommands live in one module per crate so that
//! work on the facts side and the bank side does not collide.

mod cmd_bank;
mod cmd_facts;
mod cmd_index;
mod cmd_intake;
mod cmd_mcp;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("facts") => cmd_facts::run(&args[1..]),
        Some("bank") => cmd_bank::run(&args[1..]),
        Some("intake") => cmd_intake::run(&args[1..]),
        Some("index") => cmd_index::run(&args[1..]),
        Some("mcp") => cmd_mcp::run(&args[1..]),
        Some("digest") => cmd_intake::run_digest(&args[1..]),
        _ => {
            eprintln!("usage: moneypenny <facts|bank|intake|index|digest|mcp> ...");
            2
        }
    };
    std::process::exit(code);
}
