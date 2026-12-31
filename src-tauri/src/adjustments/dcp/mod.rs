//! Adobe DNG Camera Profiles (`.dcp`).
//!
//! `parser` reads a profile file into `model`, `render` turns a profile and the light of one
//! photo into the table the picture is rendered through.

pub mod library;
pub mod model;
pub mod parser;
pub mod render;

#[cfg(test)]
pub(crate) mod rapidroom_render_tests;

pub use model::*;
pub use parser::parse_dcp;

use std::fmt;

/// Why a camera profile could not be read.
#[derive(Debug)]
pub enum DcpError {
    /// A required tag is absent.
    MissingField(&'static str),
    /// The tags contradict each other.
    InvalidValue { field: &'static str, detail: String },
    /// The file is not a DCP: bad `II` byte order or `0x4352` magic, or it is
    /// big-endian (`MM`), which we do not read.
    InvalidHeader(String),
    /// A structural read went out of bounds — the file is truncated or an
    /// offset/length is corrupt.
    Truncated(String),
    /// A tag could not be parsed (wrong type, wrong count, unsupported value).
    BadTag { tag: u16, detail: String },
    /// A file or single tag exceeds a safety size limit.
    Oversized(String),
    /// Underlying filesystem/IO error.
    Io(std::io::Error),
}

impl fmt::Display for DcpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DcpError::MissingField(field) => {
                write!(f, "missing DCP field `{field}`")
            }
            DcpError::InvalidValue { field, detail } => {
                write!(f, "invalid value for DCP field `{field}`: {detail}")
            }
            DcpError::InvalidHeader(msg) => write!(f, "invalid DCP header: {msg}"),
            DcpError::Truncated(msg) => write!(f, "truncated or corrupt DCP: {msg}"),
            DcpError::BadTag { tag, detail } => write!(f, "bad DCP tag 0x{tag:04x}: {detail}"),
            DcpError::Oversized(msg) => write!(f, "oversized DCP input: {msg}"),
            DcpError::Io(err) => write!(f, "I/O error reading DCP: {err}"),
        }
    }
}

impl std::error::Error for DcpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DcpError::Io(err) => Some(err),
            _ => None,
        }
    }
}
