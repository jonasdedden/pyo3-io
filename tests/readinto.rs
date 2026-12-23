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
fn raw_readers_use_readinto_only_from_32_kib() {
    Python::initialize();
    Python::attach(|py| {
        // `RawIOBase.read` hands `readinto` a bytearray; this crate hands it a memoryview.
        let events = "[b'x' * n for n in (32767, 32768, 1 << 20, 32767, 32768)]";
        let obj = reader(py, "RawIOBase", events, "pass");
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        for size in [32767, 32768, 1 << 20] {
            file.read_bytes(size).unwrap();
        }
        for size in [32767, 32768] {
            file.read_bytes_exact(size).unwrap();
        }
        let targets: Vec<String> = obj.getattr("targets").unwrap().extract().unwrap();
        // From Python 3.15 on, `RawIOBase.read` is the faster one for a single call.
        let once = if py.version_info() >= (3, 15) {
            "bytearray"
        } else {
            "memoryview"
        };
        assert_eq!(
            targets,
            ["bytearray", once, once, "bytearray", "memoryview"]
        );
    });
}

/// `readinto` needs a zeroed buffer, which costs far more than a read that returns little.
#[test]
fn raw_readers_use_read_after_one_that_returned_little() {
    const SIZE: usize = 1 << 20;
    Python::initialize();
    Python::attach(|py| {
        let events = "[b'x' * n for n in (1400, 1400, 1 << 20, 1 << 20, 1400)]";
        for through_std in [false, true] {
            let obj = reader(py, "RawIOBase", events, "pass");
            let mut file = PyBinaryRead::py_new(obj.clone()).unwrap();
            let bound = file.bind(py);
            let mut buf = vec![0; SIZE];
            let mut read = || {
                if through_std {
                    file.read(&mut buf).unwrap()
                } else {
                    // Remembered even if every read binds anew.
                    file.bind(py).read_bytes(SIZE).unwrap().as_bytes().len()
                }
            };
            assert_eq!([(); 4].map(|()| read()), [1400, 1400, SIZE, SIZE]);
            // Also shared with what was bound before. The end of the file changes nothing.
            assert_eq!(bound.read_bytes(SIZE).unwrap().as_bytes().len(), 1400);
            assert!(bound.read_bytes(SIZE).unwrap().as_bytes().is_empty());
            assert!(bound.read_bytes(SIZE).unwrap().as_bytes().is_empty());
            let targets: Vec<String> = obj.getattr("targets").unwrap().extract().unwrap();
            let read = "bytearray";
            // From Python 3.15 on, single reads always go through `read`.
            let readinto = if py.version_info() >= (3, 15) {
                read
            } else {
                "memoryview"
            };
            assert_eq!(
                targets,
                [readinto, read, read, readinto, readinto, read, read]
            );
            // Always asks for all of it.
            assert_eq!(sizes(&obj), [SIZE; 7]);
        }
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
            let bytes = file.bind(py).read_bytes(1 << 20).unwrap();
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
