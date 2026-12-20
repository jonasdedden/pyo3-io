//! Emits PyO3's interpreter cfgs, such as `Py_LIMITED_API` and `Py_3_11`.

fn main() {
    // src/readinto.rs needs the buffer protocol: the full API, or the limited API from 3.11.
    pyo3_build_config::use_pyo3_cfgs();
}
