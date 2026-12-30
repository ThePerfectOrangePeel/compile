//! End-to-end tests that spawn the real binary.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use compile::hash::FastHasher;

const BIN: &str = env!("CARGO_BIN_EXE_compile");

fn run(args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    run_in(None, args, stdin)
}

fn run_in(cwd: Option<&Path>, args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let mut child = command.spawn().expect("spawn compile");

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

fn checksum_of(parts: &[&[u8]]) -> String {
    let mut hasher = FastHasher::new();
    for part in parts {
        hasher.write(part);
    }
    format!("{:016x}", hasher.finish())
}

fn checksum(data: &[u8]) -> String {
    checksum_of(&[data])
}

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("compile-test-{}-{tag}.txt", std::process::id()))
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
    let path = temp_path("columns");
    std::fs::write(&path, input).expect("write temp file");

    let (code, stdout, stderr) = run(&["stats", path.to_str().expect("utf-8 temp path")], b"");
    let _ = std::fs::remove_file(&path);

    assert_eq!(code, 0, "stderr: {stderr}");
    let expected = format!(
        "{:>10} {:>10} {:>10}  checksum\n{:>10} {:>10} {:>10}  {}\n",
        "lines",
        "words",
        "bytes",
        2,
        3,
        14,
        checksum(input)
    );
    assert_eq!(stdout, expected);
}

#[test]
fn dash_reads_standard_input() {
    let input = b"alpha beta\n";
    let (code, stdout, stderr) = run(&["stats", "--json", "-"], input);
    assert_eq!(code, 0, "stderr: {stderr}");
    let expected = format!(
        "{{\"bytes\":11,\"lines\":1,\"words\":2,\"checksum\":\"{}\"}}\n",
        checksum(input)
    );
    assert_eq!(stdout, expected);
}

#[test]
fn multiple_files_are_aggregated() {
    let first = b"one two\n";
    let second = b"three\n";
    let path_a = temp_path("multi-a");
    let path_b = temp_path("multi-b");
    std::fs::write(&path_a, first).expect("write first");
    std::fs::write(&path_b, second).expect("write second");

    let args = [
        "stats",
        "--json",
        path_a.to_str().expect("utf-8 path a"),
        path_b.to_str().expect("utf-8 path b"),
    ];
    let (code, stdout, stderr) = run(&args, b"");
    let _ = std::fs::remove_file(&path_a);
    let _ = std::fs::remove_file(&path_b);

    assert_eq!(code, 0, "stderr: {stderr}");
    let expected = format!(
        "{{\"bytes\":14,\"lines\":2,\"words\":3,\"checksum\":\"{}\"}}\n",
        checksum_of(&[first, second])
    );
    assert_eq!(stdout, expected);
}

#[test]
fn double_dash_escapes_flag_like_file_names() {
    let dir = std::env::temp_dir().join(format!("compile-test-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    std::fs::write(dir.join("--json"), b"hi\n").expect("write flag-named file");

    let (code, stdout, stderr) = run_in(Some(&dir), &["stats", "--", "--json"], b"");
    let _ = std::fs::remove_file(dir.join("--json"));
    let _ = std::fs::remove_dir(&dir);

    assert_eq!(code, 0, "stderr: {stderr}");
    let expected = format!(
        "{:>10} {:>10} {:>10}  checksum\n{:>10} {:>10} {:>10}  {}\n",
        "lines",
        "words",
        "bytes",
        1,
        1,
        3,
        checksum(b"hi\n")
    );
    assert_eq!(stdout, expected);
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
