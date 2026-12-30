//! Measures the engine's scan throughput without a benchmark framework, so
//! the template keeps zero dependencies.
//!
//! Run `cargo bench --bench throughput` for the full run, or add `-- --quick`
//! for a fast smoke run.

use std::hint::black_box;
use std::time::{Duration, Instant};

use compile::engine::Accumulator;
use compile::parallel::count_reader_parallel;
use compile::IO_BUFFER_SIZE;

fn main() {
    let quick = std::env::args().any(|arg| arg == "--quick");
    let total = if quick { 4 << 20 } else { 64 << 20 };
    let runs = if quick { 3 } else { 7 };
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let data = sample_text(total);

    println!(
        "sample {} MiB, best of {runs} runs, quick={quick}",
        total >> 20
    );

    let (whole, whole_checksum) = time_scan(&data, data.len(), runs);
    report("single update", data.len(), whole);

    let (buffered, buffered_checksum) = time_scan(&data, IO_BUFFER_SIZE, runs);
    assert_eq!(
        whole_checksum, buffered_checksum,
        "chunked scan diverged from single update"
    );
    let chunk_label = format!("{} KiB chunks", IO_BUFFER_SIZE / 1024);
    report(&chunk_label, data.len(), buffered);

    let (parallel, parallel_checksum) = time_parallel(&data, threads, runs);
    assert_eq!(
        whole_checksum, parallel_checksum,
        "parallel scan diverged from single update"
    );
    let parallel_label = format!("parallel ({threads} threads)");
    report(&parallel_label, data.len(), parallel);
}

/// Best-of-`runs` seconds to scan `data` in `chunk_size` pieces, plus the
/// checksum of the last run.
fn time_scan(data: &[u8], chunk_size: usize, runs: usize) -> (f64, u64) {
    let mut best = Duration::MAX;
    let mut checksum = 0;
    for _ in 0..runs {
        let start = Instant::now();
        let mut acc = Accumulator::new();
        for chunk in data.chunks(chunk_size) {
            acc.update(black_box(chunk));
        }
        let stats = black_box(acc.finish());
        let elapsed = start.elapsed();
        checksum = stats.checksum;
        if elapsed < best {
            best = elapsed;
        }
    }
    (best.as_secs_f64(), checksum)
}

/// Best-of-`runs` seconds to scan `data` through the parallel scanner with
/// `threads` workers, plus the checksum of the last run.
fn time_parallel(data: &[u8], threads: usize, runs: usize) -> (f64, u64) {
    let mut best = Duration::MAX;
    let mut checksum = 0;
    for _ in 0..runs {
        let start = Instant::now();
        let mut acc = Accumulator::new();
        let mut reader = black_box(data);
        count_reader_parallel(&mut reader, threads, &mut acc).expect("parallel scan");
        let stats = black_box(acc.finish());
        let elapsed = start.elapsed();
        checksum = stats.checksum;
        if elapsed < best {
            best = elapsed;
        }
    }
    (best.as_secs_f64(), checksum)
}

fn report(label: &str, bytes: usize, secs: f64) {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let throughput = gib / secs.max(f64::MIN_POSITIVE);
    println!("{label:<22} {throughput:>8.2} GiB/s");
}

/// Deterministic, line-structured sample data (outside the timed region).
fn sample_text(bytes: usize) -> Vec<u8> {
    const WORDS: [&[u8]; 8] = [
        b"the", b"quick", b"brown", b"fox", b"jumps", b"over", b"lazy", b"dog",
    ];
    let mut out = Vec::with_capacity(bytes + 32);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    while out.len() < bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let word = WORDS[(state % WORDS.len() as u64) as usize];
        out.extend_from_slice(word);
        if state & 0x0f == 0 {
            out.push(b'\n');
        } else {
            out.push(b' ');
        }
    }
    out.truncate(bytes);
    out
}
