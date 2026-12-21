//! Write and flush logic shared by byte and character streams.

use crate::Error;
use pyo3::exceptions::PyBlockingIOError;
use pyo3::prelude::*;
use pyo3::{intern, PyTypeInfo};
use std::io;

/// Calls `write` with `data` of `available` bytes or characters, returning how many it accepted.
pub(crate) fn write<'py, T: PyTypeInfo>(
    obj: &Bound<'py, PyAny>,
    data: Bound<'py, T>,
    available: usize,
    unit: &'static str,
) -> io::Result<usize> {
    let py = obj.py();
    let written = match obj.call_method1(intern!(py, "write"), (data,)) {
        Ok(value) if value.is_none() => return Err(Error::would_block_write().into()),
        Ok(value) => value.extract::<usize>()?,
        Err(err) if err.is_instance_of::<PyBlockingIOError>(py) => {
            // A buffered writer may accept some input before blocking; reporting an error then
            // would make the caller resend input that was already consumed.
            let count = err
                .value(py)
                .getattr_opt(intern!(py, "characters_written"))?;
            match count.map_or(Ok(0), |count| count.extract::<usize>())? {
                0 => return Err(err.into()),
                count => count,
            }
        }
        Err(err) => return Err(err.into()),
    };
    if written > available {
        return Err(Error::ImpossibleWriteCount {
            reported: written,
            available,
            unit,
        }
        .into());
    }
    Ok(written)
}

/// Calls `flush` if the object has one; one without has nothing to flush.
pub(crate) fn flush(obj: &Bound<'_, PyAny>) -> io::Result<()> {
    if let Some(flush) = obj.getattr_opt(intern!(obj.py(), "flush"))? {
        flush.call0()?;
    }
    Ok(())
}
