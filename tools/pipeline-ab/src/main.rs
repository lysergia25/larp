//! `pipeline-ab`: how a change affects warm starts, base vs head.
//! See tools/pipeline-ab/README.md.

mod options;
mod output;
mod overlay;
mod report;
mod runner;
mod session;
mod stats;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", options::USAGE);
        return ExitCode::SUCCESS;
    }
    let options = match options::parse_args(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("pipeline-ab: {e}\n\n{}", options::USAGE);
            return ExitCode::from(2);
        }
    };
    match session::run(&options) {
        Ok(code) => ExitCode::from(code as u8),
        Err(f) => {
            eprintln!("pipeline-ab: {}", f.message);
            ExitCode::from(f.code as u8)
        }
    }
}
