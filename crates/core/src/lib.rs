//! Plikret domain layer: profiles, secrets, rules, plans and local persistence.
//!
//! The crate performs no network access, which keeps planning strictly
//! separated from the code able to modify a server.

#[macro_use]
pub mod i18n;
pub mod archive;
pub mod connection;
pub mod error;
pub mod exchange;
pub mod find;
pub mod flow;
pub mod git;
pub mod location;
pub mod manner;
pub mod model;
pub mod path;
pub mod plan;
pub mod portable;
pub mod protect;
pub mod rename;
pub mod rules;
pub mod steps;
pub mod store;
pub mod sync;
pub mod system;
pub mod tasks;
pub mod templates;
pub mod text;
pub mod vault;
pub mod xml;

pub use error::{Error, Result};
