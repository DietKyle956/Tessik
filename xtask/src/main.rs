//! Command-line entry point for `cargo xtask gen` and `cargo xtask check-gen`.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use xtask::GeneratorRegistry;

const USAGE: &str = "usage: xtask <gen|check-gen>";

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    match command.as_str() {
        "gen" => gen_command(),
        "check-gen" => check_gen_command(),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn current_repo_root() -> Result<PathBuf, ExitCode> {
    env::current_dir().map_err(|error| {
        eprintln!("xtask: failed to read current directory: {error}");
        ExitCode::FAILURE
    })
}

fn gen_command() -> ExitCode {
    let root = match current_repo_root() {
        Ok(root) => root,
        Err(code) => return code,
    };
    let registry = GeneratorRegistry::baseline();
    match xtask::run_gen(&root, &registry) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check_gen_command() -> ExitCode {
    let root = match current_repo_root() {
        Ok(root) => root,
        Err(code) => return code,
    };
    let registry = GeneratorRegistry::baseline();
    match xtask::run_check_gen(&root, &registry) {
        Ok(drift) if drift.is_empty() => ExitCode::SUCCESS,
        Ok(drift) => {
            for item in drift {
                match item {
                    xtask::Drift::Missing(path) => {
                        eprintln!("missing generated file: {}", path.display());
                    }
                    xtask::Drift::Drifted(path) => {
                        eprintln!("generated file out of date: {}", path.display());
                    }
                }
            }
            eprintln!("run `cargo xtask gen` to regenerate");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}
