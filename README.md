# compile

An aggressively optimized, **zero-dependency** Rust application template: a tiny CLI whose
hot path is a streaming scanner that classifies 64 bytes per iteration with SWAR arithmetic, wrapped
in the build, test, CI, release and supply-chain scaffolding a production app needs.

It builds offline in seconds, ships a stripped release binary held to a 1024 KiB budget in CI,
starts near-instantly, and leaves nothing in your way when you replace the demo engine with your
own workload.

## What is in the box

The template was assembled as 10 parallel workstreams ("swarm tracks"), each with a charter and
concrete outputs — see [`docs/SWARM.md`](docs/SWARM.md).

| # | Track | Where |
|---|-------|-------|
| 1 | Streaming hot-path engine (SWAR byte classification) | `src/engine.rs` |
| 2 | Fast streaming checksum (FxHash-style + splitmix64 finalizer) | `src/hash.rs` |
| 3 | Zero-alloc CLI and exit-code error model | `src/cli.rs`, `src/lib.rs`, `src/main.rs` |
| 4 | Build profiles, workspace lints, cargo aliases | `Cargo.toml`, `.cargo/config.toml`, `rust-toolchain.toml` |
| 5 | Tests: unit, differential, end-to-end, Miri, fuzz harness | `src/*.rs` tests, `tests/cli.rs`, `fuzz/` |
| 6 | Framework-free throughput benchmark + `xtask bench` | `benches/throughput.rs`, `xtask/` |
| 7 | CI: lint, 3-OS matrix, MSRV, Miri, bench smoke, size budget, cross, fuzz build, docker build, deny | `.github/workflows/ci.yml` |
| 8 | Supply-chain policy and update automation | `deny.toml`, `.github/dependabot.yml` |
| 9 | Container and release distribution | `Dockerfile`, `.github/workflows/release.yml` |
| 10 | Docs and developer experience | `README.md`, `docs/`, `rustfmt.toml`, `clippy.toml`, `.editorconfig` |

## Quick start

```sh
cargo run --release -- stats README.md        # columns
echo "hello world" | cargo run --release -- stats --json
cargo xtask check                             # fmt + clippy + tests + docs
cargo xtask bench -- --quick                  # throughput smoke run
cargo xtask size                              # release binary vs 1024 KiB budget
```

The crate has **no dependencies**, so `cargo build --release --locked` works offline with only a
Rust toolchain (1.80+; the pinned channel is in `rust-toolchain.toml`).

## Usage

```
compile stats [--json] [--threads N] [FILE]...
compile version
compile help
```

- `stats` reads the named files, or standard input when given none or `-`, and prints lines,
  words, bytes and a 64-bit non-cryptographic checksum. `--json` emits one JSON line.
  `--threads N` scans large inputs on N worker threads (default: the available cores); the
  output is identical to a single-threaded scan.
- Exit codes: `0` success, `1` runtime error (e.g. missing file), `2` usage error. A closed
  stdout pipe (`compile ... | head`) is treated as success.

## Make it your app

1. Replace the body of `src/engine.rs` (and `hash.rs` if you need a different checksum) with
   your workload. Keep the `Accumulator::update`/`finish` split so the benchmark and tests keep
   working.
2. Adjust `src/cli.rs` and the `run`/`run_stats` functions in `src/lib.rs`. The parsing style
   costs no allocations for flags; non-UTF-8 paths still work as operands.
3. If you add dependencies: delete `Cargo.lock` and let `cargo build` regenerate it, and make
   sure their licences pass `deny.toml`.
4. Update the size budget in `.github/workflows/ci.yml` (`--budget-kib`) and `xtask/src/main.rs`
   (`DEFAULT_BUDGET_KIB`) to fit your binary.
5. Replace the example `repository` URL and copyright line.

## How it is optimized

Short version; the full rationale and tuning knobs are in
[`docs/PERFORMANCE.md`](docs/PERFORMANCE.md).

- **Release profile**: `opt-level = 3`, fat LTO, one codegen unit, `panic = "abort"`,
  symbols stripped, no incremental state.
- **Hot path**: 64-byte SWAR blocks (no `unsafe`, no target intrinsics), a single `u64`
  whitespace mask per block, word starts counted as bit transitions, exact zero-byte masks for
  `\n`, and 8-byte word-at-a-time hashing fused into the same scan loop (one pass over the
  data).
- **I/O**: one 256 KiB buffer per run, reused across inputs; `Interrupted` retried; no per-read
  allocation.
- **Parallel scan**: inputs past one 2 MiB chunk are split on checksum segment boundaries,
  scanned by `std::thread::scope` workers, and merged in order — byte-for-byte identical to
  the single-threaded path (`--threads N`, default all cores).
- **Startup**: zero dependencies, no runtime, no allocator setup, help and version paths touch
  no files.
- **Binary size**: release builds strip symbols and abort on panic; CI fails if
  `target/release/compile` exceeds 1024 KiB.
- **Measurement**: `cargo bench` (best-of-N, `black_box`, deterministic sample text) and the
  `size`/`bench` gates in `cargo xtask` and CI.

## Development

```sh
cargo xtask check        # what CI runs: fmt --check, clippy -D warnings, tests, doc -D warnings
cargo xtask bench        # full benchmark
cargo xtask size         # size budget check (build release first)
```

Other entry points: `cargo c` (clippy), `cargo f` (fmt check), `cargo t` (tests),
`cargo r -- stats FILE` — all defined in `.cargo/config.toml`.

The repo enforces `unsafe_code = "forbid"`, `missing_docs`, and `clippy::all` at workspace level.
MSRV is 1.80.

## License

MIT — see [`LICENSE`](LICENSE).
