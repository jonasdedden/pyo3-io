//! Objects whose `read` is inherited from `io.RawIOBase` or `io.BufferedIOBase` are read
//! through `readinto`, into a `bytes` that is only handed out once no view of it remains.

use pyo3::{prelude::*, types::PyModule};
use pyo3_io::PyBinaryRead;
use std::{
    ffi::CString,
    io::{self, Read},
};

/// A `base` subclass with only `readinto`. Each entry of `events` is a chunk to copy in, an
/// exception to raise, `None`, or an int to return without writing.
fn reader<'py>(py: Python<'py>, base: &str, events: &str, body: &str) -> Bound<'py, PyAny> {
    let code = CString::new(format!(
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
    ))
    .unwrap();
    let module = PyModule::from_code(py, &code, c"readinto.py", c"readinto").unwrap();
    module.getattr("reader").unwrap()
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
        let obj = reader(py, "RawIOBase", "[b'a', b'b', b'c']", "pass");
        let file = PyBinaryRead::py_new(obj.clone()).unwrap().into_bound(py);
        for size in [8191, 8192, 1 << 20] {
            file.read_bytes(size).unwrap();
        }
        let targets: Vec<String> = obj.getattr("targets").unwrap().extract().unwrap();
        assert_eq!(targets, ["bytearray", "memoryview", "memoryview"]);
    });
}

#[test]
fn an_overridden_read_is_still_called() {
    Python::initialize();
    Python::attach(|py| {
        let module = PyModule::from_code(
            py,
            c"
import io
class Reader(io.RawIOBase):
    def readable(self):
        return True
    def read(self, size=-1):
        return b'via read'
    def readinto(self, b):
        raise AssertionError('readinto called')
reader = Reader()
",
            c"read.py",
            c"read",
        )
        .unwrap();
        let file = PyBinaryRead::py_new(module.getattr("reader").unwrap())
            .unwrap()
            .into_bound(py);
        assert_eq!(file.read_bytes(8).unwrap().as_bytes(), b"via read");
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
        // Keeping the exporter is too: it refuses new views once the bytes is handed out.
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
                assert_eq!(result.unwrap().as_bytes(), b"abcd", "{keep}");
                assert!(write.is_err(), "{keep}");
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
