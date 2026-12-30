//! The binary entry point: collect arguments, call [`compile::run`], and map
//! the returned code to the process exit status.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut err = stderr.lock();

    let mut code = compile::run(&args, &mut out, &mut err);

    // stdout is buffered; surface a failed final flush, except a closed pipe,
    // which is how `head` and friends say "enough".
    if let Err(error) = out.flush() {
        if error.kind() != io::ErrorKind::BrokenPipe && code == compile::EXIT_OK {
            let _ = writeln!(err, "error: {error}");
            code = compile::EXIT_FAILURE;
        }
    }

    ExitCode::from(code)
}
