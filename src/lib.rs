//! `compile` — an aggressively optimized Rust application template.
//!
//! Every layer is replaceable without touching the rest:
//!
//! - [`cli`] parses arguments into a typed [`cli::Command`] without any
//!   dependency and without allocating for flags.
//! - [`engine`] is the hot path: a streaming statistics accumulator that
//!   classifies bytes a word at a time.
//! - [`hash`] is the streaming non-cryptographic checksum the engine feeds.
//! - [`parallel`] splits large inputs into big chunks scanned on worker
//!   threads and merges the partial accumulators in order.
//!
//! The binary in `src/main.rs` stays tiny: it collects arguments, calls
//! [`run`], and maps the returned exit code to the process status.

#![forbid(unsafe_code)]

pub mod cli;
pub mod engine;
pub mod hash;
pub mod parallel;

use std::ffi::OsString;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};

use crate::cli::{Command, StatsArgs};
use crate::engine::{Accumulator, Stats};

/// Exit code for a successful run.
pub const EXIT_OK: u8 = 0;
/// Exit code for a runtime failure (I/O, permissions, ...).
pub const EXIT_FAILURE: u8 = 1;
/// Exit code for a usage error (bad flags, unknown command).
pub const EXIT_USAGE: u8 = 2;

/// Size of the read buffer used for every input stream.
///
/// 256 KiB keeps the syscall count low while staying friendly to L2 cache.
pub const IO_BUFFER_SIZE: usize = 256 * 1024;

/// Text printed by `compile help` and after usage errors.
pub const USAGE: &str = "\
compile — an aggressively optimized Rust application template

USAGE:
    compile stats [--json] [--threads N] [FILE]...
    compile version
    compile help

COMMANDS:
    stats      Count lines, words and bytes and compute a checksum.
               With no FILE, or with '-', reads standard input.
    version    Print the version.
    help       Print this message.

OPTIONS:
    --json       Emit the result as a single line of JSON.
    --threads N  Scan large inputs on N worker threads (default: all cores).
    -h, --help   Print this message.
";

/// Errors that end a run with [`EXIT_FAILURE`].
#[derive(Debug)]
pub enum RunError {
    /// Opening or reading an input failed.
    Io {
        /// Display name of the input (`-` for standard input).
        path: String,
        /// The underlying I/O error.
        source: io::Error,
    },
}

impl RunError {
    fn io(path: &str, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{path}: {source}"),
        }
    }
}

impl std::error::Error for RunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
        }
    }
}

/// Run the application with `args` (excluding the program name).
///
/// Writes results to `out` and diagnostics to `err`, returning the process
/// exit code. Keeping this free of [`std::process::exit`] makes the whole CLI
/// testable in-process.
pub fn run(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match cli::parse(args) {
        Ok(Command::Help) => report_output(out.write_all(USAGE.as_bytes()), err),
        Ok(Command::Version) => {
            let result = writeln!(
                out,
                "{} {}",
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION")
            );
            report_output(result, err)
        }
        Ok(Command::Stats(options)) => match run_stats(&options) {
            Ok(stats) => report_output(print_stats(&stats, options.json, out), err),
            Err(error) => {
                let _ = writeln!(err, "error: {error}");
                EXIT_FAILURE
            }
        },
        Err(error) => {
            let _ = writeln!(err, "error: {error}\n");
            let _ = err.write_all(USAGE.as_bytes());
            EXIT_USAGE
        }
    }
}

/// Map a write result to an exit code: a closed pipe is success, any other
/// write error is reported on `err` and fails the run.
fn report_output(result: io::Result<()>, err: &mut dyn Write) -> u8 {
    match result {
        Ok(()) => EXIT_OK,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => EXIT_OK,
        Err(error) => {
            let _ = writeln!(err, "error: {error}");
            EXIT_FAILURE
        }
    }
}

/// Read `reader` to the end in [`IO_BUFFER_SIZE`] chunks, feeding `acc`.
///
/// Retries on [`io::ErrorKind::Interrupted`], which `read` may return when a
/// signal arrives mid-call.
pub fn count_reader<R>(reader: &mut R, acc: &mut Accumulator, buf: &mut [u8]) -> io::Result<()>
where
    R: Read + ?Sized,
{
    loop {
        match reader.read(buf) {
            Ok(0) => return Ok(()),
            Ok(n) => acc.update(&buf[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
}

fn run_stats(options: &StatsArgs) -> Result<Stats, RunError> {
    let threads = options.threads.unwrap_or_else(default_threads);
    let mut acc = Accumulator::new();
    let mut buf = Vec::new();
    if threads <= 1 {
        buf.resize(IO_BUFFER_SIZE, 0);
    }

    if options.files.is_empty() {
        let stdin = io::stdin();
        let mut lock = stdin.lock();
        scan_input(&mut lock, &mut acc, threads, &mut buf)
            .map_err(|source| RunError::io("-", source))?;
    } else {
        for path in &options.files {
            let display = path.display().to_string();
            if path.as_os_str() == "-" {
                let stdin = io::stdin();
                let mut lock = stdin.lock();
                scan_input(&mut lock, &mut acc, threads, &mut buf)
                    .map_err(|source| RunError::io("-", source))?;
            } else {
                let mut file = File::open(path).map_err(|source| RunError::io(&display, source))?;
                scan_input(&mut file, &mut acc, threads, &mut buf)
                    .map_err(|source| RunError::io(&display, source))?;
            }
        }
    }

    Ok(acc.finish())
}

fn scan_input<R>(
    reader: &mut R,
    acc: &mut Accumulator,
    threads: usize,
    buf: &mut [u8],
) -> io::Result<()>
where
    R: Read + ?Sized,
{
    if threads <= 1 {
        count_reader(reader, acc, buf)
    } else {
        parallel::count_reader_parallel(reader, threads, acc)
    }
}

fn print_stats(stats: &Stats, json: bool, out: &mut dyn Write) -> io::Result<()> {
    if json {
        writeln!(
            out,
            "{{\"bytes\":{},\"lines\":{},\"words\":{},\"checksum\":\"{:016x}\"}}",
            stats.bytes, stats.lines, stats.words, stats.checksum
        )
    } else {
        writeln!(
            out,
            "{:>10} {:>10} {:>10}  checksum",
            "lines", "words", "bytes"
        )?;
        writeln!(
            out,
            "{:>10} {:>10} {:>10}  {:016x}",
            stats.lines, stats.words, stats.bytes, stats.checksum
        )
    }
}
