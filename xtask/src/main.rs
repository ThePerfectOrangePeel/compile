//! Repository automation: `cargo xtask <command>`.
//!
//! - `check` — formatting, lints, tests and docs, in that order.
//! - `size`  — enforce the release binary size budget.
//! - `bench` — run the throughput benchmark (passes extra arguments through).
//! - `help`  — this list.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

const DEFAULT_BUDGET_KIB: u64 = 1024;

const DOC_ENV: &[(&str, &str)] = &[("RUSTDOCFLAGS", "-D warnings")];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("help");
    match command {
        "check" => check(),
        "size" => size(&args[1..]),
        "bench" => bench(&args[1..]),
        "help" | "-h" | "--help" => {
            print_help();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("xtask: unknown command `{other}`");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    eprintln!("{}", HELP);
}

const HELP: &str = "\
xtask — repository automation

USAGE:
    cargo xtask check
    cargo xtask size [--budget-kib N]
    cargo xtask bench [ARGS...]
    cargo xtask help

COMMANDS:
    check    Run fmt --check, clippy -D warnings, tests and doc -D warnings.
    size     Check target/release/compile against a size budget (default 1024 KiB).
    bench    Run the throughput benchmark; ARGS go after `--` (e.g. --quick).
    help     Print this message.
";

struct Step<'a> {
    name: &'a str,
    args: &'a [&'a str],
    envs: &'a [(&'a str, &'a str)],
}

fn check() -> ExitCode {
    let steps = [
        Step {
            name: "format",
            args: &["fmt", "--all", "--", "--check"],
            envs: &[],
        },
        Step {
            name: "clippy",
            args: &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--all-features",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
            envs: &[],
        },
        Step {
            name: "test",
            args: &["test", "--workspace", "--locked"],
            envs: &[],
        },
        Step {
            name: "doc",
            args: &[
                "doc",
                "--workspace",
                "--no-deps",
                "--all-features",
                "--locked",
            ],
            envs: DOC_ENV,
        },
    ];

    for step in &steps {
        println!("==> {}: cargo {}", step.name, step.args.join(" "));
        let mut command = Command::new("cargo");
        command.args(step.args);
        for (key, value) in step.envs {
            command.env(key, value);
        }
        match command.status() {
            Ok(status) if status.success() => {}
            Ok(status) => {
                eprintln!("xtask: `{}` failed with {status}", step.name);
                return ExitCode::FAILURE;
            }
            Err(error) => {
                eprintln!("xtask: failed to run cargo: {error}");
                return ExitCode::FAILURE;
            }
        }
    }

    println!("xtask: all checks passed");
    ExitCode::SUCCESS
}

fn size(args: &[String]) -> ExitCode {
    let mut budget_kib = DEFAULT_BUDGET_KIB;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--budget-kib" {
            let Some(value) = args.get(i + 1) else {
                eprintln!("xtask: --budget-kib needs a value");
                return ExitCode::FAILURE;
            };
            match value.parse::<u64>() {
                Ok(parsed) => budget_kib = parsed,
                Err(_) => {
                    eprintln!("xtask: not a number: {value}");
                    return ExitCode::FAILURE;
                }
            }
            i += 1;
        } else {
            eprintln!("xtask: unknown argument `{}`", args[i]);
            return ExitCode::FAILURE;
        }
        i += 1;
    }

    let exe = format!("compile{}", std::env::consts::EXE_SUFFIX);
    let binary = target_dir().join("release").join(exe);
    let Ok(metadata) = std::fs::metadata(&binary) else {
        eprintln!(
            "xtask: {} not found — run `cargo build --release` first",
            binary.display()
        );
        return ExitCode::FAILURE;
    };
    let size_kib = metadata.len().div_ceil(1024);
    println!(
        "binary: {} ({} bytes, {size_kib} KiB)",
        binary.display(),
        metadata.len()
    );
    if size_kib > budget_kib {
        eprintln!("xtask: size {size_kib} KiB exceeds the {budget_kib} KiB budget");
        return ExitCode::FAILURE;
    }
    println!("xtask: within the {budget_kib} KiB budget");
    ExitCode::SUCCESS
}

fn bench(args: &[String]) -> ExitCode {
    let mut command = Command::new("cargo");
    command.args(["bench", "--bench", "throughput", "--"]);
    for arg in args {
        if arg != "--" {
            command.arg(arg);
        }
    }
    match command.status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("xtask: failed to run cargo: {error}");
            ExitCode::FAILURE
        }
    }
}

fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from("target"),
    }
}
