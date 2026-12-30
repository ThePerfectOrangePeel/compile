# Performance notes

Every optimization in this template is either free at runtime or measurable by a gate in CI.
This document records what was done and why, the knobs left for you to turn, and how to measure
changes honestly.

## 1. Build profile (`Cargo.toml`)

| Setting | Value | Why |
|---|---|---|
| `opt-level` | `3` | Full LLVM optimization pipeline. |
| `lto` | `"fat"` | Whole-program optimization across crate boundaries; with a small crate the link-time cost is negligible. |
| `codegen-units` | `1` | One unit lets LLVM inline and specialize across the entire crate instead of optimizing per-module. |
| `panic` | `"abort"` | Drops landing pads and unwinding tables: smaller code, less register pressure, no eh_frame-based unwinding. The tradeoff: a panic terminates the process (fine for a CLI; avoid for library crates). |
| `strip` | `"symbols"` | Release binaries ship without symbol tables. |
| `debug` | `0` | Release carries no DWARF. |
| `incremental` | `false` | Incremental compilation metadata is dead weight in a release artifact. |
| `overflow-checks` | `false` | Matches the release default, stated explicitly. |

Dev profile: `opt-level = 1` with line-tables-only debug info keeps rebuilds fast while running
at a usable speed; the `[profile.dev.package."*"]` entry compiles dependencies (once you add
any) at `opt-level = 2`.

Bench profile: inherits release but keeps line tables (`debug = 1`, `strip = "none"`) so
profilers can attribute samples.

### Knobs you can turn on

- **Native CPU tuning**: `RUSTFLAGS="-C target-cpu=native" cargo build --release` enables AVX2/AVX-512
  and BMI instructions on the build machine. Do not ship that binary to other CPUs; use it for
  benchmarks or self-hosted deployments.
- **PGO** (profile-guided optimization), typically 10–20% on branchy scanners:
  ```sh
  LLVM_PROFDATA="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-profdata"

  RUSTFLAGS="-Cprofile-generate=/tmp/pgo-data" cargo build --release --target-dir target/pgo
  # run representative workloads, e.g.:
  target/pgo/release/compile stats big-input.txt
  "$LLVM_PROFDATA" merge -o /tmp/pgo-data/merged.profdata /tmp/pgo-data
  RUSTFLAGS="-Cprofile-use=/tmp/pgo-data/merged.profdata -Cllvm-args=-pgo-warn-missing-function" \
      cargo build --release
  ```
  `llvm-profdata` ships in the `llvm-tools-preview` rustup component but is not put on
  `PATH`; the snippet locates it inside the active toolchain's sysroot. Merge the profile and
  apply `-Cprofile-use` with the same toolchain, since the profile format is LLVM-version
  specific. `RUSTFLAGS` is used instead of trailing `--` arguments because `cargo build`
  accepts no rustc flags of its own.
- **BOLT** (post-link optimization on Linux): `llvm-bolt target/release/compile -o compile.bolt
  -data=perf.fdata -reorder-blocks=ext-tsp -reorder-functions=hfsort`.
- **Alternate allocator**: the demo app allocates one 256 KiB buffer and a small `Vec<OsString>`
  for arguments, so the allocator barely matters. For allocation-heavy apps, add `mimalloc`
  (`mimalloc = { version = "0.1", default-features = false }`) as an optional dependency and:
  ```rust
  #[cfg(feature = "fast-alloc")]
  #[global_allocator]
  static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
  ```
  jemalloc (`tikv-jemallocator`) is the same pattern. Remember to regenerate `Cargo.lock` and
  extend the allowed licences in `deny.toml` if needed.

## 2. Hot path (`src/engine.rs`)

The reference algorithm is a byte loop. The shipped one is the same algorithm expressed as
SWAR (SIMD within a register) over 64-byte blocks, without `unsafe` or architecture intrinsics:

1. **Exact zero-byte mask**: `!(((w & 0x7f..7f) + 0x7f..7f) | w | 0x7f..7f) & 0x80..80` marks the
   high bit of every zero byte with no false positives (the classic `haszero` trick has false
   positives and is only good for an any-check; the add-or-invert form is exact per byte).
2. **Whitespace mask**: XOR the word with each of the five whitespace bytes (` `, `\t`, `\n`,
   `\x0c`, `\r`, matching `u8::is_ascii_whitespace`), OR the zero masks together.
3. **Bit gather**: multiplying the shifted mask by `0x0102_0408_1020_4080` compacts the eight
   high bits into one byte, which is slotted into a 64-bit mask covering the whole block.
4. **Word counting**: `non_ws & !((non_ws << 1) | carry)` is exactly the set of word-start
   positions in the block; one `count_ones()` counts them. The carry is the previous byte's
   state, so chunk boundaries never change the result.
5. **Newlines**: counted directly from the per-word zero-byte masks.
6. **Fused hashing**: every 8-byte word is mixed into the checksum inside the same loop, so
   the data is read once. A short misaligned prefix (at most seven bytes, to finish the word
   carried from the previous chunk) and the final `< 8` bytes take a scalar path.
7. **Tail**: full leftover 8-byte words reuse the fused word logic on an 8-bit mask; the last
   `< 8` bytes use a 256-entry lookup table.

The differential test and the fuzz target assert that any chunking of the same bytes produces
identical totals, which is the property parallel and buffered processing rely on.

If you later need more, the next step is explicit `std::arch` SIMD (SSE2/AVX2/NEON behind
runtime feature detection) or the `memchr` crate for newline scanning; both are worth it only
after the benchmark shows the engine is the bottleneck rather than I/O.

## 3. Parallel scanning (`src/parallel.rs`)

- Inputs are read in 2 MiB chunks (`PARALLEL_CHUNK_SIZE`) and scanned on worker threads spawned
  with `std::thread::scope`; the reading thread merges the partial accumulators in input order,
  so the totals equal the single-threaded scan byte for byte. `--threads N` selects the worker
  count (default: `available_parallelism`, falling back to 1); `--threads 1` uses the plain
  single-threaded reader.
- Chunk boundaries are multiples of the 16 KiB checksum segment size, so each chunk starts at a
  segment boundary (`Accumulator::new_at`) and its partial checksum merges without re-reading
  any data. When an input continues a previous one, the bytes before the next segment boundary
  are scanned on the calling thread first.
- Inputs smaller than one chunk are scanned on the calling thread and never spawn workers, and
  chunk buffers are recycled between workers, so steady-state scanning allocates nothing.
- Word counts are corrected at a seam in `Accumulator::merge`: a word continuing across the
  seam is counted once.

## 4. I/O and startup (`src/lib.rs`, `src/main.rs`)

- One 256 KiB heap buffer per run, reused across every input; reads go straight from the OS into
  it. Large enough to amortize syscalls, small enough for L2 cache.
- `io::ErrorKind::Interrupted` is retried; other errors fail fast with the path in the message.
- Output is assembled in a `BufWriter` and flushed once; a `BrokenPipe` final flush exits 0.
- Startup does no file access until `stats` opens its inputs, and argument parsing allocates only
  for the file operands. Help/version never touch the filesystem.

## 5. Checksum (`src/hash.rs`)

FxHash-style rotate-xor-multiply on 64-bit little-endian words. The stream is cut into fixed
16 KiB segments; each segment's state is weighted by its index, summed, and the sum goes through
a splitmix64 avalanche. Segment boundaries depend only on the byte offset from the start of the
stream, so streaming, chunked reads and parallel scans all produce the same digest, and a
hasher positioned at a segment boundary (`FastHasher::new_at`) can be merged into the one
before it. It is deterministic across platforms, not cryptographic — swap in `xxhash-rust` or
`blake3` if you need speed-with-security or real integrity.

## 6. Measurement

- `cargo bench` runs `benches/throughput.rs`: deterministic line-structured sample data
  (generated outside the timed region), best-of-7 (`--quick`: 4 MiB, best-of-3), `black_box`
  around inputs and results so nothing is optimized away. It prints the sample size and run
  count and reports GiB/s for a single in-memory update, for `IO_BUFFER_SIZE` (256 KiB) chunks,
  and for the parallel scanner on all available cores — the parallel line is the one that shows
  what `--threads` buys. All three must return the same checksum.
- `cargo xtask size` (and the CI `size` job) fails if the stripped release binary exceeds the
  budget (1024 KiB by default).
- For real profiling: `perf record -g target/release/compile ...` with the `bench` profile's line
  tables, or `cargo install samply && samply record ...` on macOS/Linux, or `cargo flamegraph`.
  Check instruction counts rather than wall time for micro-changes
  (`perf stat -e instructions,branches,branch-misses`), and pin the CPU governor if you can.
- CI runs a quick benchmark smoke test so the benchmark keeps compiling and running everywhere;
  it does not assert on the numbers, because shared runners are too noisy to gate on.

**No performance numbers are baked into this repo.** Hardware differs enough that a table of
figures measured elsewhere would be misleading; run the commands above on your target machine.
