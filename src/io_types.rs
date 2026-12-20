//! The table of aliases that the alias and protocol macros expand.
//!
//! Each row is `owned alias, bound alias, protocol: payload [capabilities]`. The names are
//! spelled out because `macro_rules!` cannot build identifiers.

macro_rules! io_types {
    ($define:ident) => {
        $define! {
            PyBinaryFileno, BoundPyBinaryFileno, SupportsBinaryFileno: Binary [fileno];
            PyBinarySeek, BoundPyBinarySeek, SupportsBinarySeek: Binary [seek];
            PyBinarySeekFileno, BoundPyBinarySeekFileno, SupportsBinarySeekFileno: Binary [seek, fileno];
            PyBinaryWrite, BoundPyBinaryWrite, SupportsBinaryWrite: Binary [write];
            PyBinaryWriteFileno, BoundPyBinaryWriteFileno, SupportsBinaryWriteFileno: Binary [write, fileno];
            PyBinaryWriteSeek, BoundPyBinaryWriteSeek, SupportsBinaryWriteSeek: Binary [write, seek];
            PyBinaryWriteSeekFileno, BoundPyBinaryWriteSeekFileno, SupportsBinaryWriteSeekFileno: Binary [write, seek, fileno];
            PyBinaryRead, BoundPyBinaryRead, SupportsBinaryRead: Binary [read];
            PyBinaryReadFileno, BoundPyBinaryReadFileno, SupportsBinaryReadFileno: Binary [read, fileno];
            PyBinaryReadSeek, BoundPyBinaryReadSeek, SupportsBinaryReadSeek: Binary [read, seek];
            PyBinaryReadSeekFileno, BoundPyBinaryReadSeekFileno, SupportsBinaryReadSeekFileno: Binary [read, seek, fileno];
            PyBinaryReadWrite, BoundPyBinaryReadWrite, SupportsBinaryReadWrite: Binary [read, write];
            PyBinaryReadWriteFileno, BoundPyBinaryReadWriteFileno, SupportsBinaryReadWriteFileno: Binary [read, write, fileno];
            PyBinaryReadWriteSeek, BoundPyBinaryReadWriteSeek, SupportsBinaryReadWriteSeek: Binary [read, write, seek];
            PyBinaryReadWriteSeekFileno, BoundPyBinaryReadWriteSeekFileno, SupportsBinaryReadWriteSeekFileno: Binary [read, write, seek, fileno];
            PyTextFileno, BoundPyTextFileno, SupportsTextFileno: Text [fileno];
            PyTextSeek, BoundPyTextSeek, SupportsTextSeek: Text [seek];
            PyTextSeekFileno, BoundPyTextSeekFileno, SupportsTextSeekFileno: Text [seek, fileno];
            PyTextWrite, BoundPyTextWrite, SupportsTextWrite: Text [write];
            PyTextWriteFileno, BoundPyTextWriteFileno, SupportsTextWriteFileno: Text [write, fileno];
            PyTextWriteSeek, BoundPyTextWriteSeek, SupportsTextWriteSeek: Text [write, seek];
            PyTextWriteSeekFileno, BoundPyTextWriteSeekFileno, SupportsTextWriteSeekFileno: Text [write, seek, fileno];
            PyTextRead, BoundPyTextRead, SupportsTextRead: Text [read];
            PyTextReadFileno, BoundPyTextReadFileno, SupportsTextReadFileno: Text [read, fileno];
            PyTextReadSeek, BoundPyTextReadSeek, SupportsTextReadSeek: Text [read, seek];
            PyTextReadSeekFileno, BoundPyTextReadSeekFileno, SupportsTextReadSeekFileno: Text [read, seek, fileno];
            PyTextReadWrite, BoundPyTextReadWrite, SupportsTextReadWrite: Text [read, write];
            PyTextReadWriteFileno, BoundPyTextReadWriteFileno, SupportsTextReadWriteFileno: Text [read, write, fileno];
            PyTextReadWriteSeek, BoundPyTextReadWriteSeek, SupportsTextReadWriteSeek: Text [read, write, seek];
            PyTextReadWriteSeekFileno, BoundPyTextReadWriteSeekFileno, SupportsTextReadWriteSeekFileno: Text [read, write, seek, fileno];
        }
    };
}

macro_rules! payload_type {
    (Binary) => {
        crate::BinaryPayload
    };
    (Text) => {
        crate::TextPayload
    };
}

// Whether a capability appears in the list.
macro_rules! has_capability {
    (read; read $(, $rest:ident)*) => { true };
    (write; write $(, $rest:ident)*) => { true };
    (seek; seek $(, $rest:ident)*) => { true };
    (fileno; fileno $(, $rest:ident)*) => { true };
    ($wanted:ident; $first:ident $(, $rest:ident)*) => {
        has_capability!($wanted; $($rest),*)
    };
    ($wanted:ident;) => { false };
}

pub(crate) use {has_capability, io_types, payload_type};
