//! Objects whose `read` is inherited from `io.RawIOBase` or `io.BufferedIOBase` are read
//! through `readinto`, into a `bytes` that is only handed out once no view of it remains.

mod common;

use common::eval;
use pyo3::prelude::*;
use pyo3_io::PyBinaryRead;
use std::io::{self, Read};

/// A `base` subclass with only `readinto`. Each entry of `events` is a chunk to copy in, an
/// exception to raise, `None`, or an int to return without writing.
fn reader<'py>(py: Python<'py>, base: &str, events: &str, body: &str) -> Bound<'py, PyAny> {
    let code = format!(
        r#"
import io
class Reader(io.{base}):
    def __init__(self):
        self.events, self.sizes, self.targets, self.kept = iter({events}), [], [], []
    def readable(self):
        return True
    def readinto(self, b):
        self.sizes.append(len(b))
        self.targets.append(type(b).__name__)
        event = next(self.events, b"")
        if isinstance(event, BaseException):
            # A fresh instance: the listed one would keep this frame, and `b`, alive.
            raise type(event)(*event.args)
        if event is None or isinstance(event, int):
            return event
        {body}
        b[:len(event)] = event
        return len(event)
reader = Reader()
"#
    );
    eval(py, &code, "reader")
}

fn sizes(reader: &Bound<'_, PyAny>) -> Vec<usize> {
    reader.getattr("sizes").unwrap().extract().unwrap()
}

#[test]
fn raw_and_buffered_readers_without_read_go_through_readinto() {
    Python::initialize();
    Python::attach(|py| {
        for base in ["RawIOBase", "BufferedIOBase"] {
            let obj = reader(py, base, "[b'abcd', b'ef', b'']", "pass");
            let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
            assert_eq!(file.read_bytes(4).unwrap().as_bytes(), b"abcd");
            // A short read comes back at its own length.
            assert_eq!(file.read_bytes(4).unwrap().as_bytes(), b"ef");
            assert!(file.read_bytes(4).unwrap().as_bytes().is_empty());
            assert_eq!(sizes(&obj), [4, 4, 4], "{base}");
        }
    });
}

#[test]
fn raw_readers_use_readinto_only_from_8_kib() {
    Python::initialize();
    Python::attach(|py| {
        // `RawIOBase.read` hands `readinto` a bytearray; this crate hands it a memoryview.
        let events = "[b'x' * n for n in (8191, 8192, 1 << 20)]";
        let obj = reader(py, "RawIOBase", events, "pass");
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        for size in [8191, 8192, 1 << 20] {
            file.read_bytes(size).unwrap();
        }
        let targets: Vec<String> = obj.getattr("targets").unwrap().extract().unwrap();
        assert_eq!(targets, ["bytearray", "memoryview", "memoryview"]);
    });
}

/// A `base` subclass whose `readinto` marks the buffer, to tell a new one, which is zeroed, from one
/// that it got before. Each of `returned` is what a call returns.
fn marking_reader<'py>(py: Python<'py>, base: &str, returned: &str) -> Bound<'py, PyAny> {
    let code = format!(
        r#"
import io
class Reader(io.{base}):
    def __init__(self):
        self.returned, self.reused, self.sizes, self.kept = iter({returned}), [], [], []
    def readable(self):
        return True
    def readinto(self, b):
        self.reused.append(b[-1] == 1 or b[0] == 1)
        self.sizes.append(len(b))
        b[0] = b[-1] = 1
        returned = next(self.returned, 0)
        if returned == "keep":
            self.kept.append(b[1:])
            return None
        return returned
reader = Reader()
"#
    );
    eval(py, &code, "reader")
}

fn reused(reader: &Bound<'_, PyAny>) -> Vec<bool> {
    reader.getattr("reused").unwrap().extract().unwrap()
}

/// Zeroing a new buffer costs far more than a read that returns little.
#[test]
fn a_buffer_that_was_not_filled_is_used_again() {
    const SIZE: usize = 1 << 20;
    // What each read returns, `None` if it would block, and whether it gets the buffer of the last.
    let reads = [
        (Some(1400), false),
        (Some(1400), true),
        (None, true),
        (None, true),
        (Some(SIZE / 2), true),
        // This one goes to the caller.
        (Some(SIZE), true),
        (None, false),
        (Some(SIZE), true),
        (Some(SIZE), false),
        (Some(1400), false),
        // Not kept beyond the end of the file.
        (Some(0), true),
        (Some(0), false),
    ];
    Python::initialize();
    Python::attach(|py| {
        let returned: Vec<_> = reads
            .iter()
            .map(|(returned, _)| returned.map_or("None".to_owned(), |len| len.to_string()))
            .collect();
        let returned = format!("[{}]", returned.join(", "));
        for (base, through_std) in [
            ("RawIOBase", false),
            ("RawIOBase", true),
            ("BufferedIOBase", false),
            ("BufferedIOBase", true),
        ] {
            let obj = marking_reader(py, base, &returned);
            let mut file = PyBinaryRead::py_new(obj.clone()).unwrap();
            let mut buf = vec![0; SIZE];
            for (returned, _) in reads {
                let result = if through_std {
                    file.read(&mut buf)
                } else {
                    // Kept even if every read binds anew.
                    let bytes = file.bind(py).read_bytes(SIZE);
                    bytes.map(|bytes| bytes.as_bytes().len())
                };
                match returned {
                    Some(len) => assert_eq!(result.unwrap(), len),
                    None => assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock),
                }
            }
            assert_eq!(reused(&obj), reads.map(|(_, reused)| reused), "{base}");
            // Always asks for all of it.
            assert_eq!(sizes(&obj), [SIZE; 12]);
        }
    });
}

#[test]
fn a_smaller_read_uses_part_of_the_last_buffer() {
    Python::initialize();
    Python::attach(|py| {
        let obj = marking_reader(py, "BufferedIOBase", "[10, 20, 60, 10, 40, 10]");
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        // 60 is all that was asked for, but not all of the buffer. 100 is too large for it, and 49
        // too small.
        for (size, len) in [(90, 10), (80, 20), (60, 60), (100, 10), (49, 40), (49, 10)] {
            assert_eq!(file.read_bytes(size).unwrap().as_bytes().len(), len);
        }
        assert_eq!(sizes(&obj), [90, 80, 60, 100, 49, 49]);
        assert_eq!(reused(&obj), [false, true, true, false, false, true]);
    });
}

#[test]
fn using_a_buffer_again_does_not_change_what_was_read() {
    Python::initialize();
    Python::attach(|py| {
        for keep in ["pass", "self.kept.append(b.obj)"] {
            let events = "[b'abc', b'de', None, b'fghi', b'jkl']";
            let obj = reader(py, "BufferedIOBase", events, keep);
            let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
            let read = |_| file.read_bytes(4);
            let results: Vec<_> = (0..5).map(read).collect();
            for kept in obj.getattr("kept").unwrap().try_iter().unwrap() {
                let memoryview = py.import("builtins").unwrap().getattr("memoryview");
                let view = memoryview.unwrap().call1((kept.unwrap(),)).unwrap();
                view.set_item(0, 120).unwrap();
            }
            let results: Vec<_> = results
                .iter()
                .map(|result| result.as_ref().ok().map(|bytes| bytes.as_bytes()))
                .collect();
            let expected: [Option<&[u8]>; 5] =
                [Some(b"abc"), Some(b"de"), None, Some(b"fghi"), Some(b"jkl")];
            assert_eq!(results, expected, "{keep}");
        }
    });
}

#[test]
fn a_buffer_that_was_retained_is_not_used_again() {
    Python::initialize();
    Python::attach(|py| {
        let obj = marking_reader(py, "BufferedIOBase", "['keep', 3]");
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        let err = file.read_bytes(4).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        // The next read is not to blame.
        assert_eq!(file.read_bytes(4).unwrap().as_bytes().len(), 3);
        assert_eq!(reused(&obj), [false, false]);
    });
}

#[test]
fn an_overridden_read_is_still_called() {
    Python::initialize();
    Python::attach(|py| {
        let code = "
import io
class Raw(io.RawIOBase):
    def readable(self):
        return True
    def readinto(self, b):
        raise AssertionError('readinto called')
class Reader(Raw):
    def read(self, size=-1):
        return b'via read'
on_class = Reader()
on_instance = Raw()
on_instance.read = on_class.read
";
        for name in ["on_class", "on_instance"] {
            let file = PyBinaryRead::py_new(eval(py, code, name)).unwrap();
            // Large enough that an inherited `read` would be bypassed.
            let bytes = file.bind(py).read_bytes(8192).unwrap();
            assert_eq!(bytes.as_bytes(), b"via read", "{name}");
        }
    });
}

#[test]
fn read_bytes_exact_fills_the_remainder_and_retries_interruptions() {
    Python::initialize();
    Python::attach(|py| {
        let obj = reader(
            py,
            "BufferedIOBase",
            "[b'ab', InterruptedError(), b'cde', b'f']",
            "pass",
        );
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        assert_eq!(file.read_bytes_exact(5).unwrap().as_bytes(), b"abcde");
        assert!(file.read_bytes_exact(0).unwrap().as_bytes().is_empty());
        let err = file.read_bytes_exact(2).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(sizes(&obj), [5, 3, 3, 2, 1]);
    });
}

#[test]
fn std_reads_copy_out_of_readinto() {
    Python::initialize();
    Python::attach(|py| {
        let obj = reader(py, "BufferedIOBase", "[b'abc', b'def', b'gh']", "pass");
        let mut file = PyBinaryRead::py_new(obj).unwrap().into_bound(py);
        let mut buf = [0; 6];
        file.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abcdef");
        let mut rest = Vec::new();
        file.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"gh");
    });
}

#[test]
fn read_to_end_does_not_zero_a_large_buffer_to_find_the_end() {
    Python::initialize();
    Python::attach(|py| {
        let events = "[b'x' * 65536, b'x' * 131072, b'x' * 10000]";
        let obj = reader(py, "RawIOBase", events, "import time; time.sleep(0.001)");
        let mut file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        let mut out = Vec::new();
        assert_eq!(file.read_to_end(&mut out).unwrap(), 206_608);
        assert_eq!(sizes(&obj), [65536, 131_072, 262_144, 20000]);
    });
}

#[test]
fn readinto_results_are_validated() {
    Python::initialize();
    Python::attach(|py| {
        let obj = reader(
            py,
            "BufferedIOBase",
            "[None, 5, -1, PermissionError('denied')]",
            "pass",
        );
        let file = PyBinaryRead::py_new(obj).unwrap().into_bound(py);
        for kind in [
            io::ErrorKind::WouldBlock,
            io::ErrorKind::InvalidData,
            io::ErrorKind::Other,
            io::ErrorKind::PermissionDenied,
        ] {
            assert_eq!(file.read_bytes(4).unwrap_err().kind(), kind);
        }
    });
}

#[test]
fn a_retained_buffer_is_never_handed_out() {
    Python::initialize();
    Python::attach(|py| {
        // Keeping the view itself is harmless: it is released after the call.
        // Keeping what it views is too: writing to that does not reach the bytes handed out.
        for (keep, handed_out) in [
            ("self.kept.append(b)", true),
            ("self.kept.append(b.obj)", true),
            ("self.kept.append(b[1:])", false),
        ] {
            let obj = reader(py, "BufferedIOBase", "[b'abcd']", keep);
            let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
            let result = file.read_bytes(4);
            let kept = obj.getattr("kept").unwrap().get_item(0).unwrap();
            let write = py
                .import("builtins")
                .unwrap()
                .getattr("memoryview")
                .unwrap()
                .call1((kept,))
                .and_then(|view| view.set_item(0, 120));
            if handed_out {
                // Compared only after the attempt to write.
                assert_eq!(result.unwrap().as_bytes(), b"abcd", "{keep}");
            } else {
                let err = result.unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidData);
                assert!(err.to_string().contains("kept a reference"), "{err}");
                // The kept slice stays usable: Python owns the memory behind it.
                write.unwrap();
            }
        }
    });
}

/// The next read may never come, and until then the memory would be lost.
#[test]
fn a_huge_buffer_is_not_kept() {
    const MAX: usize = 16 << 20;
    Python::initialize();
    Python::attach(|py| {
        for (size, expected) in [(MAX, [false, true]), (MAX + 1, [false, false])] {
            let obj = marking_reader(py, "RawIOBase", "[1400, None]");
            let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
            assert_eq!(file.read_bytes(size).unwrap().as_bytes().len(), 1400);
            assert!(file.read_bytes(size).is_err());
            assert_eq!(reused(&obj), expected, "{size}");
        }
    });
}

#[test]
fn a_buffer_resized_between_reads_is_an_error() {
    Python::initialize();
    Python::attach(|py| {
        let keep = "self.kept += [x for x in __import__('gc').get_referents(b.obj) \
            if isinstance(x, io.BytesIO)]";
        let obj = reader(py, "BufferedIOBase", "[b'abc', b'd', b'ef']", keep);
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        assert_eq!(file.read_bytes(8).unwrap().as_bytes(), b"abc");
        let kept = obj.getattr("kept").unwrap().get_item(0).unwrap();
        kept.call_method1("truncate", (2,)).unwrap();
        let err = file.read_bytes(8).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // Not used again after that.
        assert_eq!(file.read_bytes(8).unwrap().as_bytes(), b"ef");
    });
}
