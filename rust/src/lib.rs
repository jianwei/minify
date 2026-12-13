pub mod cache;
pub mod compat;
mod config;
pub mod disk;
pub mod protocol;
pub mod resolver;
mod shared;
pub mod static_service;
pub mod styles;
pub mod transform;

pub use config::{Config, NO_MIN_PATTERN};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Kind {
    Js,
    Css,
}
