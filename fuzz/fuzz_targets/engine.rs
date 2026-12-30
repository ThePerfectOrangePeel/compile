#![no_main]

use libfuzzer_sys::fuzz_target;

use compile::engine::Accumulator;

fuzz_target!(|data: &[u8]| {
    // Feeding the same bytes in different chunkings must give identical totals.
    let mut whole = Accumulator::new();
    whole.update(data);
    let expected = whole.finish();

    for stride in [1usize, 3, 7, 8, 63, 64, 65] {
        let mut split = Accumulator::new();
        for chunk in data.chunks(stride) {
            split.update(chunk);
        }
        assert_eq!(split.finish(), expected, "chunking by {stride} changed the result");
    }
});
