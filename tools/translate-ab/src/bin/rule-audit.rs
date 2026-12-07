//! `rule-audit`: which rules by hash and replacement shaders a revision of larp no longer needs
//! for the title's programs. See tools/translate-ab/README.md.

use std::process::ExitCode;

use translate_ab::audit::run;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", run::USAGE);
        return ExitCode::SUCCESS;
    }
    let options = match run::parse_args(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("rule-audit: {e}\n\n{}", run::USAGE);
            return ExitCode::from(2);
        }
    };
    match run::run(&options) {
        Ok(code) => ExitCode::from(code as u8),
        Err(f) => {
            eprintln!("rule-audit: {}", f.message);
            ExitCode::from(f.code as u8)
        }
    }
}
