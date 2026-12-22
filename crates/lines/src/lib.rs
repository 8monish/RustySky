//! The line grammar a planner writes (`click 10 20`, `type "hi"`,
//! `press ctrl+t`, `box 10 20 30 40 "Search"`): parsing, validation, key
//! names, drawings and the 0-1000 grid. See NOTICE for its origin and licence.

pub mod commands;
pub mod draw;
pub mod keys;
pub mod links;
mod pattern;
#[rustfmt::skip]
#[allow(dead_code)]
mod pyclass;
mod re;
mod text;

pub use commands::{Command, LineParser, NORM1000, PIXELS, Parsed, Rejected};
