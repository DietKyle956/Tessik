//! Command-line entry point for `cargo xtask`.
//!
//! Supported commands: `gen`, `check-gen`, `check-docs`, `card-harness --check`,
//! `omp-manifest --check|--update`, and `omp-probe`.

use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use xtask::GeneratorRegistry;
use xtask::omp_manifest::{DirectoryAssetSource, ManifestUpdate};

const USAGE: &str = "usage: xtask <gen|check-gen|check-docs|card-harness --check|omp-manifest --check|omp-manifest --update --version <version> --assets-dir <dir>|omp-probe [--binary <path>] [--record|--no-record] [--output <path>] [--skip-if-unconfigured]|omp-probe --verify-output <path>>";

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
        "check-docs" => {
            if args.next().is_some() {
                return usage_error();
            }
            check_docs_command()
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
        "omp-manifest" => omp_manifest_command(args),
        "omp-probe" => omp_probe_command(args),
        _ => usage_error(),
    }
}

fn check_docs_command() -> ExitCode {
    let root = match current_repo_root() {
        Ok(root) => root,
        Err(code) => return code,
    };
    match xtask::docs::check_docs(&root) {
        Ok(violations) if violations.is_empty() => ExitCode::SUCCESS,
        Ok(violations) => {
            for violation in violations {
                eprintln!("{violation}");
            }
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("xtask: failed to check docs: {error}");
            ExitCode::FAILURE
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

fn omp_manifest_command(mut args: impl Iterator<Item = String>) -> ExitCode {
    let Some(mode) = args.next() else {
        return usage_error();
    };
    match mode.as_str() {
        "--check" => {
            if args.next().is_some() {
                return usage_error();
            }
            omp_manifest_check_command()
        }
        "--update" => {
            let mut version = None;
            let mut assets_dir = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--version" => {
                        if version.is_some() {
                            return usage_error();
                        }
                        let Some(value) = args.next() else {
                            return usage_error();
                        };
                        version = Some(value);
                    }
                    "--assets-dir" => {
                        if assets_dir.is_some() {
                            return usage_error();
                        }
                        let Some(value) = args.next() else {
                            return usage_error();
                        };
                        assets_dir = Some(PathBuf::from(value));
                    }
                    _ => return usage_error(),
                }
            }
            let (Some(version), Some(assets_dir)) = (version, assets_dir) else {
                return usage_error();
            };
            omp_manifest_update_command(&version, &assets_dir)
        }
        _ => usage_error(),
    }
}

fn omp_manifest_check_command() -> ExitCode {
    let root = match current_repo_root() {
        Ok(root) => root,
        Err(code) => return code,
    };
    match xtask::omp_manifest::verify_manifest(&root) {
        Ok(report) => {
            if let Err(error) = std::io::stdout().write_all(report.render().as_bytes()) {
                eprintln!("xtask: failed to write OMP manifest report: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn omp_probe_command(mut args: impl Iterator<Item = String>) -> ExitCode {
    let mut binary: Option<PathBuf> = None;
    let mut record = true;
    let mut record_specified = false;
    let mut output: Option<PathBuf> = None;
    let mut skip_if_unconfigured = false;
    let mut verify_output: Option<PathBuf> = None;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--binary" => {
                if binary.is_some() {
                    return usage_error();
                }
                let Some(value) = args.next() else {
                    return usage_error();
                };
                binary = Some(PathBuf::from(value));
            }
            "--record" => {
                if record_specified {
                    return usage_error();
                }
                record_specified = true;
                record = true;
            }
            "--no-record" => {
                if record_specified {
                    return usage_error();
                }
                record_specified = true;
                record = false;
            }
            "--output" => {
                if output.is_some() {
                    return usage_error();
                }
                let Some(value) = args.next() else {
                    return usage_error();
                };
                output = Some(PathBuf::from(value));
            }
            "--skip-if-unconfigured" => {
                if skip_if_unconfigured {
                    return usage_error();
                }
                skip_if_unconfigured = true;
            }
            "--verify-output" => {
                if verify_output.is_some() {
                    return usage_error();
                }
                let Some(value) = args.next() else {
                    return usage_error();
                };
                verify_output = Some(PathBuf::from(value));
            }
            _ => return usage_error(),
        }
    }

    if let Some(path) = verify_output {
        if binary.is_some() || record_specified || output.is_some() || skip_if_unconfigured {
            return usage_error();
        }
        return omp_probe_verify_output_command(&path);
    }

    omp_probe_run_command(
        binary.as_deref(),
        record,
        output.as_deref(),
        skip_if_unconfigured,
    )
}

fn omp_probe_verify_output_command(path: &Path) -> ExitCode {
    match xtask::omp_probe::verify_output_file(path) {
        Ok(serialized) => {
            if let Err(error) = writeln!(std::io::stdout(), "{serialized}") {
                eprintln!("xtask: failed to write contract probe output: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn omp_probe_run_command(
    binary: Option<&Path>,
    record: bool,
    output: Option<&Path>,
    skip_if_unconfigured: bool,
) -> ExitCode {
    let root = match current_repo_root() {
        Ok(root) => root,
        Err(code) => return code,
    };
    let options = xtask::omp_probe::ProbeOptions::new(&root)
        .with_binary(binary)
        .with_record(record)
        .with_output(output)
        .with_skip_when_binary_missing(skip_if_unconfigured);
    match xtask::omp_probe::run_probe(options) {
        Ok(xtask::omp_probe::OmpProbeOutcome::Skipped(reason)) => {
            println!("omp-probe: skipped ({})", reason.as_str());
            ExitCode::SUCCESS
        }
        Ok(xtask::omp_probe::OmpProbeOutcome::Completed(completed)) => {
            if let Err(error) = writeln!(std::io::stdout(), "{}", completed.serialized) {
                eprintln!("xtask: failed to write contract probe output: {error}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn omp_manifest_update_command(version: &str, assets_dir: &PathBuf) -> ExitCode {
    let root = match current_repo_root() {
        Ok(root) => root,
        Err(code) => return code,
    };
    let update = ManifestUpdate {
        version: version.to_string(),
        assets_source: Box::new(DirectoryAssetSource::new(assets_dir)),
    };
    match xtask::omp_manifest::update_manifest(&root, &update) {
        Ok(manifest) => {
            println!(
                "omp-manifest: updated resources/omp/manifest.json to version {} (protocol {})",
                manifest.version, manifest.protocol
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}
