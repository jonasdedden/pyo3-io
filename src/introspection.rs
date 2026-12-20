//! A `typing.Protocol` per payload kind and capability set, naming the methods the Rust side
//! calls, for `FromPyObject::INPUT_TYPE` to point at.
//!
//! The protocols only exist in the generated stubs, where a protocol appears if a signature uses
//! it. The method signatures are Rust types: arguments are annotated with what Rust passes, return
//! values with what Rust accepts back.

use crate::io_types::{has_capability, io_types, payload_type};
use crate::Payload;
use pyo3::buffer::PyBuffer;
use pyo3::inspect::PyStaticExpr;
use pyo3::types::{PyInt, PyString};
use pyo3::{type_hint_identifier, Py};

/// Appends the methods of each capability, then declares the protocol. Text seeking also needs
/// `tell`. `flush` is optional at runtime, so no protocol requires it.
macro_rules! protocol {
    ($protocol:ident $payload:ident [] $($methods:tt)*) => {
        pyo3::pyprotocol! {
            pub(crate) $protocol { $($methods)* }
        }
    };
    ($protocol:ident Binary [read $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol Binary [$($rest)*] $($methods)*
            fn read(&self, size: usize) -> Option<PyBuffer<u8>>;);
    };
    ($protocol:ident Text [read $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol Text [$($rest)*] $($methods)*
            fn read(&self, size: usize) -> Option<Py<PyString>>;);
    };
    ($protocol:ident Binary [write $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol Binary [$($rest)*] $($methods)*
            fn write(&self, data: &[u8]) -> Option<usize>;);
    };
    ($protocol:ident Text [write $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol Text [$($rest)*] $($methods)*
            fn write(&self, data: &str) -> Option<usize>;);
    };
    ($protocol:ident Binary [seek $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol Binary [$($rest)*] $($methods)*
            fn seek(&self, offset: i64, whence: i32) -> u64;);
    };
    ($protocol:ident Text [seek $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol Text [$($rest)*] $($methods)*
            fn seek(&self, offset: Py<PyInt>, whence: i32) -> Py<PyInt>;
            fn tell(&self) -> Py<PyInt>;);
    };
    ($protocol:ident $payload:ident [fileno $($rest:ident)*] $($methods:tt)*) => {
        protocol!($protocol $payload [$($rest)*] $($methods)*
            fn fileno(&self) -> i32;);
    };
}

const fn index(text: bool, read: bool, write: bool, seek: bool, fileno: bool) -> usize {
    ((text as usize) << 4)
        | ((read as usize) << 3)
        | ((write as usize) << 2)
        | ((seek as usize) << 1)
        | fileno as usize
}

macro_rules! define_protocols {
    ($($alias:ident, $bound:ident, $protocol:ident: $payload:ident [$($capability:ident),+];)*) => {
        $(protocol!($protocol $payload [$($capability)*]);)*

        const HINTS: [PyStaticExpr; 32] = {
            let mut hints = [type_hint_identifier!("typing", "Any"); 32];
            $(
                hints[index(
                    <payload_type!($payload)>::IS_TEXT,
                    has_capability!(read; $($capability),*),
                    has_capability!(write; $($capability),*),
                    has_capability!(seek; $($capability),*),
                    has_capability!(fileno; $($capability),*),
                )] = $protocol::TYPE_HINT;
            )*
            hints
        };
    };
}

io_types!(define_protocols);

/// The protocol for a payload kind and capability set, or `typing.Any` if nothing is required.
pub(crate) const fn protocol_hint(
    text: bool,
    read: bool,
    write: bool,
    seek: bool,
    fileno: bool,
) -> PyStaticExpr {
    HINTS[index(text, read, write, seek, fileno)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_selector_names_exactly_its_capabilities() {
        for text in [false, true] {
            for bits in 0..16 {
                let read = bits & 8 != 0;
                let write = bits & 4 != 0;
                let seek = bits & 2 != 0;
                let fileno = bits & 1 != 0;
                let hint = protocol_hint(text, read, write, seek, fileno);
                let expected = if bits == 0 {
                    "typing.Any".to_owned()
                } else {
                    format!(
                        "Supports{}{}{}{}{}",
                        if text { "Text" } else { "Binary" },
                        if read { "Read" } else { "" },
                        if write { "Write" } else { "" },
                        if seek { "Seek" } else { "" },
                        if fileno { "Fileno" } else { "" },
                    )
                };
                assert_eq!(hint.to_string(), expected);
            }
        }
    }
}
