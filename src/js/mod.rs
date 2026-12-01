//! JavaScript runtime semantics the CLI contract depends on.
//!
//! The tool was first written in TypeScript; its output (JSON bytes, number
//! and date formatting, V8 error messages, path normalization, string order)
//! is the contract. These modules reproduce exactly those behaviours.

pub mod buffer;
pub mod date;
pub mod json;
pub mod number;
pub mod path;
pub mod string;

pub use json::{Object, Value};
