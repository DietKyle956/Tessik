//! Command-line entry point for `cargo xtask`.
//!
//! Supported commands: `gen`, `check-gen`, and `card-harness --check`.

use std::env;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use xtask::GeneratorRegistry;

const USAGE: &str = "usage: xtask <gen|check-gen|card-harness --check>";

fn usage_error() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    if env::var_os(xtask::card_harness::loopback::LOGGING_PROBE_ENV).is_some() {
        return match xtask::card_harness::loopback::run_logging_probe() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        return usage_error();
    };

    match command.as_str() {
        "gen" => {
            if args.next().is_some() {
                return usage_error();
            }
            gen_command()
        }
        "check-gen" => {
            if args.next().is_some() {
                return usage_error();
            }
            check_gen_command()
        }
        "card-harness" => {
            let Some(flag) = args.next() else {
                return usage_error();
            };
            if flag != "--check" || args.next().is_some() {
                return usage_error();
            }
            card_harness_check_command()
        }
        _ => usage_error(),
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

fn card_harness_check_command() -> ExitCode {
    let report = xtask::card_harness::run();
    let rendered = report.render();
    if let Err(error) = std::io::stdout().write_all(rendered.as_bytes()) {
        eprintln!("xtask: failed to write harness report: {error}");
        return ExitCode::FAILURE;
    }
    if report.is_success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
