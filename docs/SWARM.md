# Swarm tracks

The template was built as 10 independent workstreams — "the swarm" — each with one clear
charter, disjoint outputs, and a shared set of merge rules (no external dependencies, no
`unsafe`, no unbudgeted binary size, every claim measurable by a command in the repo).

A chat session may run these tracks itself, one after another, when no sub-agent spawner is
available; the charters below are also written so they can be pasted verbatim into ten
parallel agent threads and merged afterwards. Each track lists its charter and the files it
owns.

## The 10 trackers

| # | Charter | Owns |
|---|---------|------|
| 1 | **Hot-path engine.** Make the streaming statistics scan as fast as possible without `unsafe`. SWAR over 64-byte blocks, exact zero-byte masks, bit-transition word counting, checksum hashing fused into the same word loop, scalar tail. Keep a naive reference and differential tests proving every chunking is identical. | `src/engine.rs` |
| 2 | **Checksum.** A streaming 64-bit non-cryptographic hash tuned for 8-byte chunks, chunk-boundary independent, with a real finalizer. Document what it is not (cryptographic). | `src/hash.rs` |
| 3 | **CLI and error model.** Zero-dependency argument parsing on `&str` views with `OsString` path fidelity; typed commands; exit codes 0/1/2; broken-pipe handling; pure `run(args, out, err)` so the CLI is testable without spawning. | `src/cli.rs`, `src/lib.rs`, `src/main.rs` |
| 4 | **Build configuration.** Release profile with fat LTO, one codegen unit, abort panics, stripped symbols; fast dev profile; workspace lints (`unsafe_code = forbid`, `missing_docs`, `clippy::all`); pinned toolchain; cargo aliases. | `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml`, `clippy.toml`, `rustfmt.toml` |
| 5 | **Testing.** Unit tests next to code, exhaustive single-byte classification, differential random test against the reference, chunk-invariance tests, end-to-end binary tests, Miri in CI, a `cargo-fuzz` target asserting chunk invariance. | `src/*.rs` `#[cfg(test)]` modules, `tests/cli.rs`, `fuzz/` |
| 6 | **Benchmark and tasks.** Dependency-free best-of-N throughput benchmark with `black_box`; an `xtask` crate for `check`, `size` (budget gate), and `bench`. | `benches/throughput.rs`, `xtask/` |
| 7 | **CI pipeline.** Format check, clippy `-D warnings`, rustdoc `-D warnings`, tests on Linux/macOS/Windows, MSRV 1.80 job, Miri job, bench smoke, binary size budget, static-musl cross builds, fuzz-crate build, Docker image build and smoke run, cargo-deny. | `.github/workflows/ci.yml` |
| 8 | **Supply chain.** Licence/advisory/ban/source policy, wildcard-pin ban, weekly Dependabot for cargo and actions. | `deny.toml`, `.github/dependabot.yml` |
| 9 | **Container and release.** Minimal multi-stage Dockerfile (distroless cc runtime), tag-triggered release workflow building five targets and attaching archives with generated notes. | `Dockerfile`, `.dockerignore`, `.github/workflows/release.yml` |
| 10 | **Docs and developer experience.** README, performance rationale with tuning knobs (PGO, BOLT, native CPU, allocators, profiling), this swarm file, editor and whitespace hygiene, licence. | `README.md`, `docs/`, `.editorconfig`, `.gitattributes`, `.gitignore`, `LICENSE` |

## Merge rules the swarm agreed on

1. **Zero external dependencies.** Anything that would add a crate must justify its startup,
   binary-size and supply-chain cost; optional features are documented instead.
2. **No `unsafe`.** Enforced by `unsafe_code = "forbid"` at workspace level.
3. **Determinism.** Identical bytes give identical results regardless of chunking, OS or
   architecture (little-endian word loads are explicitly converted).
4. **Every claim has a gate.** Performance claims point at `cargo bench`; size claims are
   enforced by `xtask size`; correctness claims are enforced by tests and the Miri job.
5. **No invented numbers.** The docs state what was optimized and how to measure it, not
   benchmark figures measured on some other machine.

## Running tracks as parallel agents

Give each agent one row of the table as its prompt, plus the merge rules, plus the file list as
its writable scope. After all tracks finish, run `cargo xtask check` and `cargo xtask bench`
once on the merged tree; conflicts should be resolved in favour of the merge rules.
