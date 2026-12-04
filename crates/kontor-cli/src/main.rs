//! The `kontor` binary. Subcommands live in one module per crate so that
//! work on the facts side and the bank side does not collide.

mod cmd_bank;
mod cmd_facts;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("facts") => cmd_facts::run(&args[1..]),
        Some("bank") => cmd_bank::run(&args[1..]),
        _ => {
            eprintln!("usage: kontor <facts|bank> ...");
            2
        }
    };
    std::process::exit(code);
}
