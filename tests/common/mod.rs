use pyo3::{prelude::*, types::PyDict};
use std::ffi::CString;

/// Runs `source` in a namespace of its own, so tests cannot see each other's, and returns `name`.
pub fn eval<'py>(py: Python<'py>, source: &str, name: &str) -> Bound<'py, PyAny> {
    let globals = PyDict::new(py);
    py.run(&CString::new(source).unwrap(), Some(&globals), None)
        .unwrap();
    globals.as_any().get_item(name).unwrap()
}
