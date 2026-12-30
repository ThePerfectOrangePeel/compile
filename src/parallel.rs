//! Parallel scanning across worker threads.
//!
//! Large inputs are read in [`PARALLEL_CHUNK_SIZE`] chunks, each scanned by a
//! worker thread spawned with [`std::thread::scope`], and the partial
//! accumulators are merged in input order on the reading thread. Chunk
//! boundaries are multiples of the checksum segment size, so the partial
//! checksums combine into exactly the single-threaded digest.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Mutex;
use std::thread;

use crate::engine::Accumulator;
use crate::hash::CHECKSUM_SEGMENT_SIZE;

/// Bytes per work chunk handed to a worker thread.
///
/// A multiple of [`CHECKSUM_SEGMENT_SIZE`], so every chunk boundary is also a
/// checksum segment boundary.
pub const PARALLEL_CHUNK_SIZE: usize = 2 * 1024 * 1024;

const _: () = assert!(PARALLEL_CHUNK_SIZE % CHECKSUM_SEGMENT_SIZE == 0);

struct Chunk {
    seq: usize,
    offset: u64,
    data: Vec<u8>,
}

struct Partial {
    seq: usize,
    acc: Accumulator,
    buf: Vec<u8>,
}

/// Scan `reader` to the end using up to `threads` worker threads, merging the
/// totals into `acc`.
///
/// Bytes before the next checksum segment boundary are scanned on the calling
/// thread first, so `acc` may be at any position. Inputs smaller than one
/// chunk are scanned without spawning any thread. The totals are identical to
/// [`crate::count_reader`], byte for byte.
pub fn count_reader_parallel<R>(
    reader: &mut R,
    threads: usize,
    acc: &mut Accumulator,
) -> io::Result<()>
where
    R: Read + ?Sized,
{
    scan_parallel_with_chunk(reader, threads.max(1), acc, PARALLEL_CHUNK_SIZE)
}

fn scan_parallel_with_chunk<R>(
    reader: &mut R,
    threads: usize,
    acc: &mut Accumulator,
    chunk_size: usize,
) -> io::Result<()>
where
    R: Read + ?Sized,
{
    debug_assert!(chunk_size > 0 && chunk_size % CHECKSUM_SEGMENT_SIZE == 0);
    align_to_segment(reader, acc)?;
    let base = acc.bytes;

    // Read the first chunk on the calling thread: inputs that end inside it
    // finish right here, without spawning workers.
    let mut first = vec![0u8; chunk_size];
    let first_read = read_chunk(reader, &mut first)?;
    if first_read < chunk_size {
        acc.update(&first[..first_read]);
        return Ok(());
    }

    let (work_tx, work_rx) = mpsc::sync_channel::<Chunk>(threads);
    let work_rx = Mutex::new(work_rx);
    let (result_tx, result_rx) = mpsc::channel::<Partial>();

    let total = thread::scope(|scope| {
        for _ in 0..threads {
            let work_rx = &work_rx;
            let result_tx = result_tx.clone();
            scope.spawn(move || {
                loop {
                    let chunk = work_rx.lock().expect("work receiver poisoned").recv();
                    let Ok(chunk) = chunk else { break };
                    let mut partial = Accumulator::new_at(chunk.offset);
                    partial.update(&chunk.data);
                    let partial = Partial {
                        seq: chunk.seq,
                        acc: partial,
                        buf: chunk.data,
                    };
                    if result_tx.send(partial).is_err() {
                        break;
                    }
                }
            });
        }
        drop(result_tx);

        pump(reader, chunk_size, base, first, work_tx, &result_rx)
    })?;

    acc.merge(&total);
    Ok(())
}

/// Read and dispatch chunks, merging finished partial results in order.
fn pump<R>(
    reader: &mut R,
    chunk_size: usize,
    base: u64,
    first: Vec<u8>,
    work_tx: SyncSender<Chunk>,
    result_rx: &Receiver<Partial>,
) -> io::Result<Accumulator>
where
    R: Read + ?Sized,
{
    let mut total = Accumulator::new_at(base);
    let mut pending: BTreeMap<usize, Partial> = BTreeMap::new();
    let mut spare: Vec<Vec<u8>> = Vec::new();
    let mut next_seq = 0usize;
    let mut next_merge = 0usize;
    let mut next_data = Some(first);

    loop {
        let data = match next_data.take() {
            Some(buf) => buf,
            None => {
                let mut buf = spare.pop().unwrap_or_else(|| vec![0u8; chunk_size]);
                if buf.len() != chunk_size {
                    buf.resize(chunk_size, 0);
                }
                let read = read_chunk(reader, &mut buf)?;
                if read == 0 {
                    break;
                }
                buf.truncate(read);
                buf
            }
        };
        let seq = next_seq;
        let offset = base + seq as u64 * chunk_size as u64;
        if work_tx.send(Chunk { seq, offset, data }).is_err() {
            break;
        }
        next_seq += 1;
        drain(
            result_rx,
            &mut pending,
            &mut spare,
            &mut next_merge,
            &mut total,
        );
    }

    drop(work_tx);
    while next_merge < next_seq {
        let received = result_rx
            .recv()
            .map_err(|_| io::Error::other("a scan worker stopped unexpectedly"))?;
        pending.insert(received.seq, received);
        merge_ready(&mut pending, &mut spare, &mut next_merge, &mut total);
    }
    Ok(total)
}

fn drain(
    result_rx: &Receiver<Partial>,
    pending: &mut BTreeMap<usize, Partial>,
    spare: &mut Vec<Vec<u8>>,
    next_merge: &mut usize,
    total: &mut Accumulator,
) {
    while let Ok(partial) = result_rx.try_recv() {
        pending.insert(partial.seq, partial);
        merge_ready(pending, spare, next_merge, total);
    }
}

fn merge_ready(
    pending: &mut BTreeMap<usize, Partial>,
    spare: &mut Vec<Vec<u8>>,
    next_merge: &mut usize,
    total: &mut Accumulator,
) {
    while let Some(partial) = pending.remove(next_merge) {
        total.merge(&partial.acc);
        spare.push(partial.buf);
        *next_merge += 1;
    }
}

/// Scan the bytes before the next checksum segment boundary so the parallel
/// loop starts aligned.
fn align_to_segment<R>(reader: &mut R, acc: &mut Accumulator) -> io::Result<()>
where
    R: Read + ?Sized,
{
    let offset = acc.bytes % CHECKSUM_SEGMENT_SIZE as u64;
    if offset == 0 {
        return Ok(());
    }
    let mut buf = vec![0u8; CHECKSUM_SEGMENT_SIZE - offset as usize];
    let read = read_chunk(reader, &mut buf)?;
    acc.update(&buf[..read]);
    Ok(())
}

/// Fill `buf` unless the input ends first; returns the number of bytes read.
fn read_chunk<R>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize>
where
    R: Read + ?Sized,
{
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Stats;

    fn sample(len: usize) -> Vec<u8> {
        let mut state = 0x1234_5678_9abc_def1_u64;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let byte = match state % 9 {
                0 => b'\n',
                1 => b' ',
                2 => b'\t',
                _ => b'a' + (state % 26) as u8,
            };
            out.push(byte);
        }
        out
    }

    fn sequential(data: &[u8]) -> Stats {
        let mut acc = Accumulator::new();
        acc.update(data);
        acc.finish()
    }

    fn parallel(data: &[u8], threads: usize, chunk_size: usize) -> Stats {
        let mut reader = data;
        let mut acc = Accumulator::new();
        scan_parallel_with_chunk(&mut reader, threads, &mut acc, chunk_size)
            .expect("parallel scan");
        acc.finish()
    }

    #[test]
    fn parallel_scan_matches_sequential_scan() {
        let data = sample(CHECKSUM_SEGMENT_SIZE * 2 + 123);
        let expected = sequential(&data);
        for threads in [1, 3] {
            let stats = parallel(&data, threads, CHECKSUM_SEGMENT_SIZE);
            assert_eq!(stats, expected, "threads {threads}");
        }
    }

    #[test]
    fn parallel_scan_continues_after_an_unaligned_prefix() {
        let first = sample(1000);
        let second = sample(CHECKSUM_SEGMENT_SIZE * 2 + 77);
        let mut expected = Accumulator::new();
        expected.update(&first);
        expected.update(&second);
        let expected = expected.finish();

        let mut acc = Accumulator::new();
        acc.update(&first);
        let mut reader = second.as_slice();
        scan_parallel_with_chunk(&mut reader, 3, &mut acc, CHECKSUM_SEGMENT_SIZE)
            .expect("parallel scan");
        assert_eq!(acc.finish(), expected);
    }

    #[test]
    fn small_inputs_never_need_workers() {
        let data = sample(500);
        let mut acc = Accumulator::new();
        let mut reader = data.as_slice();
        count_reader_parallel(&mut reader, 8, &mut acc).expect("parallel scan");
        assert_eq!(acc.finish(), sequential(&data));

        let empty: &[u8] = &[];
        let mut acc = Accumulator::new();
        let mut reader = empty;
        count_reader_parallel(&mut reader, 4, &mut acc).expect("parallel scan");
        assert_eq!(acc.finish(), sequential(&[]));
    }
}
