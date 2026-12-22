//! Binary readers follow the Python buffer protocol and Rust's `Read` contract.

mod common;

use common::eval;
use pyo3::prelude::*;
use pyo3_io::PyBinaryRead;
use std::{
    ffi::CString,
    io::{self, Read},
    sync::{Mutex, PoisonError},
};

/// Held by the tests that time reads, as they would slow each other down by competing for the GIL.
static TIMING: Mutex<()> = Mutex::new(());

fn reader(events: &str) -> PyBinaryRead {
    Python::initialize();
    Python::attach(|py| {
        let code = format!(
            r#"
from array import array
class Reader:
    mode = "rb"
    def __init__(self):
        self.events = iter({events})
    def read(self, size):
        assert size > 0, "only positive bounded reads are supported"
        value = next(self.events, b"")
        if isinstance(value, BaseException):
            raise value
        return value
reader = Reader()
"#
        );
        PyBinaryRead::py_new(eval(py, &code, "reader")).unwrap()
    })
}

#[test]
fn read_bytes_keeps_the_original_bytes_and_snapshots_other_buffers() {
    Python::initialize();
    Python::attach(|py| {
        let obj = eval(
            py,
            "
class Reader:
    data = bytearray(b'abcdef')
    original = bytes(data)
    chunks = iter([original, data, memoryview(data)[::-2]])
    def read(self, size):
        return next(self.chunks)
reader = Reader()
",
            "reader",
        );
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        let original = file.read_bytes(6).unwrap();
        assert!(original.is(obj.getattr("original").unwrap()));
        let mutable = file.read_bytes(6).unwrap();
        let strided = file.read_bytes(3).unwrap();
        drop(file);
        obj.getattr("data")
            .unwrap()
            .call_method0("reverse")
            .unwrap();
        assert_eq!(mutable.as_bytes(), b"abcdef");
        assert_eq!(strided.as_bytes(), b"fdb");
    });
}

#[test]
fn read_bytes_propagates_errors_without_retrying() {
    let file = reader(
        "[None, 'text', b'abc', memoryview(array('I', [1, 2])), \
         InterruptedError(), PermissionError('denied')]",
    );
    Python::attach(|py| {
        let file = file.into_bound(py);
        for kind in [
            io::ErrorKind::WouldBlock,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidData,
            io::ErrorKind::Interrupted,
            io::ErrorKind::PermissionDenied,
        ] {
            assert_eq!(file.read_bytes(2).unwrap_err().kind(), kind);
        }
    });
}

#[test]
fn read_bytes_exact_joins_short_reads_and_retries_interruptions() {
    let file = reader("[b'ab', InterruptedError(), bytearray(b'cd'), b'e', b'fg']");
    Python::attach(|py| {
        let file = file.into_bound(py);
        assert_eq!(file.read_bytes_exact(5).unwrap().as_bytes(), b"abcde");
        // A zero-size request makes no call; the reader rejects size 0.
        assert!(file.read_bytes_exact(0).unwrap().as_bytes().is_empty());
        assert_eq!(
            file.read_bytes_exact(3).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    });
    let file = reader("[b'a', PermissionError('denied')]");
    Python::attach(|py| {
        let err = file.into_bound(py).read_bytes_exact(2).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    });
}

#[test]
fn read_bytes_exact_asks_for_the_remainder_and_keeps_a_full_first_read() {
    Python::initialize();
    Python::attach(|py| {
        let (file, reader) = recording_reader(py, 6);
        let file = file.into_bound(py);
        let whole = file.read_bytes_exact(4).unwrap();
        assert_eq!(whole.as_bytes(), &[0, 1, 2, 3]);
        assert_eq!(asked(&reader), [4]);
        let err = file.read_bytes_exact(4).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(asked(&reader), [4, 4, 2]);
    });
}

#[test]
fn buffers_are_raw_bytes_not_integer_sequences() {
    Python::initialize();
    for expression in [
        "b'abc'",
        "bytearray(b'abc')",
        "memoryview(b'abcdef')[::2]",
        "memoryview(b'abcdef')[::-1]",
        "array('I', [1, 2])",
        "memoryview(array('I', [1, 2]))",
        "memoryview(array('I', [1, 2, 3, 4]))[::2]",
        "memoryview(b'abcdef').cast('B', shape=[2, 3])",
    ] {
        let expected = Python::attach(|py| {
            let code = CString::new(format!("memoryview({expression}).tobytes()")).unwrap();
            let locals = pyo3::types::PyDict::new(py);
            locals
                .set_item(
                    "array",
                    py.import("array").unwrap().getattr("array").unwrap(),
                )
                .unwrap();
            py.eval(&code, None, Some(&locals))
                .unwrap()
                .extract::<Vec<u8>>()
                .unwrap()
        });
        let mut file = reader(&format!("[{expression}]"));
        let mut out = [0; 64];
        let count = file.read(&mut out).unwrap();
        assert_eq!(&out[..count], expected, "{expression}");
    }
}

#[test]
fn non_buffers_and_oversized_results_leave_destination_untouched() {
    for events in ["[[1, 2]]", "[b'abc']", "[memoryview(array('I', [1, 2]))]"] {
        let mut file = reader(events);
        let mut out = [99; 2];
        assert_eq!(
            file.read(&mut out).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(out, [99; 2]);
    }
}

#[test]
fn bulk_reads_use_positive_sizes_and_retry_interruptions() {
    let events = "[InterruptedError(), b'a', InterruptedError(), b'bc']";
    let mut file = reader(events);
    let mut out = b"prefix".to_vec();
    assert_eq!(file.read_to_end(&mut out).unwrap(), 3);
    assert_eq!(out, b"prefixabc");

    let mut file = reader(events);
    let mut out = [0; 3];
    file.read_exact(&mut out).unwrap();
    assert_eq!(&out, b"abc");

    let mut file = reader(events);
    let mut out = String::from("prefix");
    assert_eq!(file.read_to_string(&mut out).unwrap(), 3);
    assert_eq!(out, "prefixabc");
}

#[test]
fn read_to_end_keeps_partial_data_on_error() {
    let mut file = reader("[b'abc', BlockingIOError()]");
    let mut out = b"prefix".to_vec();
    assert_eq!(
        file.read_to_end(&mut out).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(out, b"prefixabc");
}

#[test]
fn read_to_string_uses_std_partial_error_and_utf8_semantics() {
    for (events, kind, expected) in [
        (
            "[b'abc', BlockingIOError()]",
            io::ErrorKind::WouldBlock,
            "prefixabc",
        ),
        ("[b'abc', b'\\xff']", io::ErrorKind::InvalidData, "prefix"),
        (
            "[b'abc', b'\\xff', BlockingIOError()]",
            io::ErrorKind::WouldBlock,
            "prefix",
        ),
    ] {
        let mut file = reader(events);
        let mut out = String::from("prefix");
        assert_eq!(file.read_to_string(&mut out).unwrap_err().kind(), kind);
        assert_eq!(out, expected);
    }
}

#[test]
fn read_to_string_joins_characters_split_across_reads() {
    let mut file = reader("[b'\\xc3', b'\\xa9', b'z']");
    let mut out = String::from("prefix");
    assert_eq!(file.read_to_string(&mut out).unwrap(), 3);
    assert_eq!(out, "prefixéz");

    let mut file = reader("[b'\\xc3', b'\\xa9', b'z']");
    let mut out = String::new();
    assert_eq!(file.read_to_string(&mut out).unwrap(), 3);
    assert_eq!(out, "éz");
}

#[test]
fn read_to_end_rejects_an_overlong_chunk_and_keeps_what_came_before() {
    // Larger than any bulk read size.
    let mut file = reader("[b'ab', b'x' * (64 * 1024 + 1)]");
    let mut out = b"prefix".to_vec();
    assert_eq!(
        file.read_to_end(&mut out).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(out, b"prefixab");
}

/// The most that `read_exact` and `read_to_end` ask a fast local source for at once.
const EXACT_PIECE: usize = 256 * 1024;
const TO_END_PIECE: usize = 64 * 1024;

/// Reads `len` bytes of a repeating pattern, recording every size it is asked for.
fn recording_reader(py: Python<'_>, len: usize) -> (PyBinaryRead, Bound<'_, PyAny>) {
    let code = format!(
        r#"
import time
class Reader:
    def __init__(self, data):
        self.data, self.sizes = memoryview(data), []
        self.round_trip = self.per_mib = 0
        self.fast_up_to = 0  # The largest size that takes no round trip.
        self.slow_reads = None  # The indices of the reads that take a round trip, if not all.
    def read(self, size):
        slow = self.slow_reads is None or len(self.sizes) in self.slow_reads
        if self.round_trip and slow and size > self.fast_up_to:
            time.sleep(self.round_trip)
        # Not slept, as some systems stretch short sleeps to several times their length.
        done = time.perf_counter() + self.per_mib * min(size, len(self.data)) / 2**20
        while time.perf_counter() < done:
            pass
        self.sizes.append(size)
        chunk, self.data = self.data[:size], self.data[size:]
        return bytes(chunk)
reader = Reader((bytes(range(256)) * ({len} // 256 + 1))[:{len}])
"#
    );
    let reader = eval(py, &code, "reader");
    (PyBinaryRead::py_new(reader.clone()).unwrap(), reader)
}

fn asked(reader: &Bound<'_, PyAny>) -> Vec<usize> {
    reader.getattr("sizes").unwrap().extract().unwrap()
}

#[test]
fn read_bytes_makes_one_call_even_for_zero_short_reads_and_eof() {
    Python::initialize();
    Python::attach(|py| {
        let (file, reader) = recording_reader(py, 3);
        let file = file.into_bound(py);
        assert!(file.read_bytes(0).unwrap().as_bytes().is_empty());
        assert_eq!(file.read_bytes(8).unwrap().as_bytes(), &[0, 1, 2]);
        assert!(file.read_bytes(1).unwrap().as_bytes().is_empty());
        assert_eq!(asked(&reader), [0, 8, 1]);
    });
}

#[test]
fn large_reads_are_split_only_for_fast_local_sources() {
    let _alone = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    Python::initialize();
    Python::attach(|py| {
        let len = 4 << 20;
        let expected: Vec<u8> = (0..=255u8).cycle().take(len).collect();
        let mut buf = vec![0; len];

        let (file, reader) = recording_reader(py, len);
        file.bind(py).read_exact(&mut buf).unwrap();
        assert_eq!(buf, expected);
        assert_eq!(asked(&reader), [len]);

        // A buffer over a file or `BytesIO` exposes it as `raw`.
        let local_sizes = |read_to_end, round_trip: f64, slow_reads: Option<Vec<usize>>| {
            let (file, reader) = recording_reader(py, len);
            let raw = py.import("io").unwrap().call_method0("BytesIO").unwrap();
            reader.setattr("raw", raw).unwrap();
            reader.setattr("round_trip", round_trip).unwrap();
            reader.setattr("slow_reads", slow_reads).unwrap();
            let mut file = file.into_bound(py);
            let mut buf = Vec::new();
            if read_to_end {
                file.read_to_end(&mut buf).unwrap();
            } else {
                buf.resize(len, 0);
                file.read_exact(&mut buf).unwrap();
            }
            assert_eq!(buf, expected);
            asked(&reader)
        };
        for (read_to_end, piece) in [(false, EXACT_PIECE), (true, TO_END_PIECE)] {
            // The system can slow down any read, so allow for a few tries.
            let stays_split = (0..5).any(|_| {
                let sizes = local_sizes(read_to_end, 0.0, None);
                sizes.iter().all(|&size| size <= piece)
            });
            assert!(stays_split, "{read_to_end}");
        }
        // A read as slow as one that has to wait for the GIL ends the splitting.
        let sizes = local_sizes(false, 0.005, None);
        assert_eq!(sizes, [EXACT_PIECE, len - EXACT_PIECE]);
        let sizes = local_sizes(true, 0.005, None);
        assert_eq!(sizes[..4], [1, 2, 4, 8].map(|n| n * TO_END_PIECE));
        assert_eq!(sizes.len(), 8, "{sizes:?}");
        // So do several shorter waits, also when Python's buffer answers most reads.
        for (read_to_end, piece) in [(false, EXACT_PIECE), (true, TO_END_PIECE)] {
            let sizes = local_sizes(read_to_end, 0.002, Some(vec![0, 4, 8, 12]));
            assert!(sizes.iter().any(|&size| size > piece), "{sizes:?}");
        }
    });
}

#[test]
fn slow_reads_stay_split_for_a_pipe_but_not_for_a_file_that_refuses_to_seek() {
    let _alone = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    Python::initialize();
    Python::attach(|py| {
        // Python opens a pipe as a plain file, but its reads wait for the writer.
        let pipe = eval(
            py,
            r#"
import io, os
read, write = os.pipe()
os.close(write)
pipe = io.FileIO(read)
"#,
            "pipe",
        );
        let file_in_memory = py.import("io").unwrap().call_method0("BytesIO").unwrap();
        for (raw, round_trip, stays_split) in [
            (&pipe, 0.0, true),
            (&pipe, 0.005, true),
            (&file_in_memory, 0.005, false),
        ] {
            for read_to_end in [false, true] {
                let len = 1 << 20;
                let (file, reader) = recording_reader(py, len);
                reader.setattr("raw", raw).unwrap();
                // Only what is underneath tells whether it is a pipe.
                let not_seekable = eval(py, "f = lambda: False", "f");
                reader.setattr("seekable", not_seekable).unwrap();
                reader.setattr("round_trip", round_trip).unwrap();
                let mut file = file.into_bound(py);
                let mut buf = Vec::new();
                if read_to_end {
                    file.read_to_end(&mut buf).unwrap();
                } else {
                    buf.resize(len, 0);
                    file.read_exact(&mut buf).unwrap();
                }
                assert_eq!(buf.len(), len);
                let sizes = asked(&reader);
                let split = sizes.iter().all(|&size| size <= 64 * 1024);
                assert_eq!(split, stays_split, "{sizes:?}");
            }
        }

        // Asked only once per file, as it is slow on Windows. Detached too.
        for detached in [false, true] {
            let mut buf = vec![0; EXACT_PIECE];
            let (mut file, reader) = recording_reader(py, 2 * buf.len());
            reader.setattr("raw", &pipe).unwrap();
            if detached {
                file.read_exact(&mut buf).unwrap();
                reader.setattr("raw", &file_in_memory).unwrap();
                file.read_exact(&mut buf).unwrap();
            } else {
                let mut file = file.into_bound(py);
                file.read_exact(&mut buf).unwrap();
                reader.setattr("raw", &file_in_memory).unwrap();
                file.read_exact(&mut buf).unwrap();
            }
            assert_eq!(asked(&reader), [64 * 1024; 8], "{detached}");
        }
        pipe.call_method0("close").unwrap();
    });
}

#[test]
fn read_exact_remembers_a_slow_local_source_and_bounds_its_reads() {
    let _alone = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    Python::initialize();
    Python::attach(|py| {
        const SPLIT: usize = EXACT_PIECE;
        let slow_local = |len| {
            let (file, reader) = recording_reader(py, len);
            let raw = py.import("io").unwrap().call_method0("BytesIO").unwrap();
            reader.setattr("raw", raw).unwrap();
            reader.setattr("round_trip", 0.005).unwrap();
            (file, reader)
        };
        let expected = [SPLIT, SPLIT, 2 * SPLIT, 2 * SPLIT];
        let mut buf = vec![0; 2 * SPLIT];
        let (file, reader) = slow_local(6 * SPLIT);
        let mut file = file.into_bound(py);
        for _ in 0..3 {
            file.read_exact(&mut buf).unwrap();
        }
        assert_eq!(asked(&reader), expected);
        // Detached too, where every call binds the file anew.
        let (mut file, reader) = slow_local(6 * SPLIT);
        for _ in 0..3 {
            file.read_exact(&mut buf).unwrap();
        }
        assert_eq!(asked(&reader), expected);

        // Once nothing waits any more, back to small reads, though large ones still take long.
        let mut buf = vec![0; 4 * SPLIT];
        let (file, reader) = slow_local(100 * buf.len());
        let mut file = file.into_bound(py);
        file.read_exact(&mut buf).unwrap();
        assert_eq!(asked(&reader), [SPLIT, 3 * SPLIT]);
        reader.setattr("round_trip", 0.05).unwrap();
        reader.setattr("fast_up_to", SPLIT).unwrap();
        let recovers = (0..90).any(|_| {
            file.read_exact(&mut buf).unwrap();
            asked(&reader).ends_with(&[SPLIT; 4])
        });
        assert!(recovers, "{:?}", asked(&reader));

        // At most half of the buffer at once, or 64 MiB if that is more.
        for (mib, max) in [(8, (8 << 20) - SPLIT), (160, 80 << 20)] {
            let len = mib << 20;
            let (file, reader) = slow_local(len);
            file.into_bound(py).read_exact(&mut vec![0; len]).unwrap();
            let sizes = asked(&reader);
            assert_eq!(sizes[..2], [SPLIT, max]);
            // Few reads, though a large one can take long enough for a small one to be tried.
            assert!(sizes.len() <= 6, "{sizes:?}");
            assert!(sizes.iter().all(|&size| size <= max), "{sizes:?}");
        }
    });
}

#[test]
fn bulk_read_sizes_are_bounded_and_honour_reserved_capacity() {
    let _alone = TIMING.lock().unwrap_or_else(PoisonError::into_inner);
    Python::initialize();
    Python::attach(|py| {
        // Each call is a round trip, so few of them, whatever the size.
        for (len, calls) in [(1 << 20, 6), (4 << 20, 8), (32 << 20, 12)] {
            let (file, reader) = recording_reader(py, len);
            reader.setattr("round_trip", 0.005).unwrap();
            let mut out = Vec::new();
            assert_eq!(file.bind(py).read_to_end(&mut out).unwrap(), len);
            let expected: Vec<u8> = (0..=255u8).cycle().take(len).collect();
            assert!(out == expected, "{len}");
            let sizes = asked(&reader);
            assert_eq!(sizes.len(), calls, "{sizes:?}");
            // No chunk outgrows half of what is already there, beyond the first few MiB.
            let mut read = 0;
            for &size in &sizes {
                assert!(0 < size && size <= (4 << 20).max(read / 2), "{sizes:?}");
                read = len.min(read + size);
            }
        }

        // A slow link takes as long per byte whatever the size, so larger reads gain nothing.
        let (file, reader) = recording_reader(py, 16 << 20);
        reader.setattr("per_mib", 0.02).unwrap();
        file.bind(py).read_to_end(&mut Vec::new()).unwrap();
        let sizes = asked(&reader);
        assert!(sizes.iter().all(|&size| size <= 4 << 20), "{sizes:?}");

        // A buffer sized for a small stream is filled by one read, then one more finds the end.
        let (file, reader) = recording_reader(py, 50_000);
        let mut out = Vec::with_capacity(50_000);
        assert_eq!(file.bind(py).read_to_end(&mut out).unwrap(), 50_000);
        assert_eq!(asked(&reader)[0], 50_000);
        assert_eq!(asked(&reader).len(), 2);
    });
}
