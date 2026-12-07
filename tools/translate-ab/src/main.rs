//! `translate-ab`: how a change affects shader translation, base vs head.
//! See tools/translate-ab/README.md.

use std::process::ExitCode;

use translate_ab::{command, session};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", command::USAGE);
        return ExitCode::SUCCESS;
    }
    let options = match command::parse_args(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("translate-ab: {e}\n\n{}", command::USAGE);
            return ExitCode::from(2);
        }
    };
    match session::run(&options) {
        Ok(code) => ExitCode::from(code as u8),
        Err(f) => {
            eprintln!("translate-ab: {}", f.message);
            ExitCode::from(f.code as u8)
        }
    }
}
