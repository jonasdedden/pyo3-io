//! Bulk reads while another Python thread holds on to the GIL. In a test binary of its own, as that
//! thread would slow down every other test in the process.

mod common;

use common::eval;
use pyo3::prelude::*;
use pyo3_io::PyBinaryReadSeek;
use std::{
    io::{Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

#[test]
fn a_busy_thread_does_not_make_bulk_reads_of_a_file_crawl() {
    Python::initialize();
    Python::attach(|py| {
        // Every read of a file releases the GIL and then waits a switch interval to get it back.
        // Reading in 64 KiB pieces throughout would take 128 of them: over 6 s.
        let class = eval(
            py,
            r#"
import sys, tempfile, threading
class Env:
    def __init__(self, buffering):
        self.buffering = buffering
    def __enter__(self):
        self.file = tempfile.TemporaryFile(buffering=self.buffering)
        self.file.write(bytes(8 << 20))
        self.file.seek(0)
        self.interval = sys.getswitchinterval()
        sys.setswitchinterval(0.05)
        self.stop = False
        self.thread = threading.Thread(target=self.spin)
        self.thread.start()
        return self.file
    def spin(self):
        while not self.stop:
            pass
    def __exit__(self, *_):
        self.stop = True
        self.thread.join()
        sys.setswitchinterval(self.interval)
        self.file.close()
"#,
            "Env",
        );
        // Unbuffered, the default up to Python 3.13, the default since, and a large one.
        for buffering in [0, 8 << 10, 128 << 10, 1 << 20] {
            let env = class.call1((buffering,)).unwrap();
            let source = env.call_method0("__enter__").unwrap();
            let mut file = PyBinaryReadSeek::py_new(source).unwrap().into_bound(py);
            let mut buf = vec![1; 8 << 20];
            let started = Instant::now();
            let exact = file.read_exact(&mut buf);
            let exact_took = started.elapsed();
            file.seek(SeekFrom::Start(0)).unwrap();
            let mut all = Vec::new();
            let started = Instant::now();
            let to_end = file.read_to_end(&mut all);
            let to_end_took = started.elapsed();
            env.call_method1("__exit__", (py.None(), py.None(), py.None()))
                .unwrap();
            exact.unwrap();
            to_end.unwrap();
            assert!(buf.iter().chain(&all).all(|&byte| byte == 0));
            assert_eq!(all.len(), 8 << 20);
            assert!(
                exact_took < Duration::from_secs(3),
                "{buffering}: {exact_took:?}"
            );
            assert!(
                to_end_took < Duration::from_secs(3),
                "{buffering}: {to_end_took:?}"
            );
        }
    });
}
