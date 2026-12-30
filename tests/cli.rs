//! End-to-end tests that spawn the real binary.

use std::io::Write;
use std::process::{Command, Stdio};

use compile::hash::FastHasher;

const BIN: &str = env!("CARGO_BIN_EXE_compile");

fn run(args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let mut child = Command::new(BIN)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn compile");

    let mut stdin_pipe = child.stdin.take().expect("stdin pipe");
    stdin_pipe.write_all(stdin).expect("write stdin");
    drop(stdin_pipe);

    let output = child.wait_with_output().expect("wait for compile");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn checksum(data: &[u8]) -> String {
    let mut hasher = FastHasher::new();
    hasher.write(data);
    format!("{:016x}", hasher.finish())
}

#[test]
fn stats_json_over_stdin() {
    let input = b"hello world\nfoo bar baz\n";
    let (code, stdout, stderr) = run(&["stats", "--json"], input);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(
        stdout,
        format!(
            "{{\"bytes\":24,\"lines\":2,\"words\":5,\"checksum\":\"{}\"}}\n",
            checksum(input)
        )
    );
}

#[test]
fn stats_columns_read_a_file() {
    let input = b"one two\nthree\n";
    let path = std::env::temp_dir().join(format!("compile-test-{}.txt", std::process::id()));
    std::fs::write(&path, input).expect("write temp file");

    let (code, stdout, stderr) = run(&["stats", path.to_str().expect("utf-8 temp path")], b"");
    let _ = std::fs::remove_file(&path);

    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("14"), "bytes column missing: {stdout}");
    assert!(
        stdout.contains(&checksum(input)),
        "checksum missing: {stdout}"
    );
}

#[test]
fn missing_file_is_a_runtime_error() {
    let (code, _stdout, stderr) = run(&["stats", "definitely-not-a-real-file-xyz"], b"");
    assert_eq!(code, 1);
    assert!(stderr.starts_with("error: "), "stderr: {stderr}");
}

#[test]
fn unknown_flag_is_a_usage_error() {
    let (code, _stdout, stderr) = run(&["stats", "--nope"], b"");
    assert_eq!(code, 2);
    assert!(stderr.contains("unknown flag"), "stderr: {stderr}");
    assert!(stderr.contains("USAGE"), "stderr: {stderr}");
}

#[test]
fn help_exits_zero_everywhere() {
    let cases: [&[&str]; 4] = [&["help"], &["--help"], &["-h"], &[]];
    for args in cases {
        let (code, stdout, stderr) = run(args, b"");
        assert_eq!(code, 0, "args {args:?} stderr: {stderr}");
        assert!(stdout.contains("USAGE"), "args {args:?} stdout: {stdout}");
    }
}

#[test]
fn version_prints_the_package_version() {
    let (code, stdout, stderr) = run(&["version"], b"");
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(
        stdout.trim(),
        format!("compile {}", env!("CARGO_PKG_VERSION"))
    );
}
