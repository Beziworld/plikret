//! Plikret domain layer: profiles, secrets, rules, plans and local persistence.
//!
//! The crate performs no network access, which keeps planning strictly
//! separated from the code able to modify a server.

#[macro_use]
pub mod i18n;
pub mod connection;
pub mod error;
pub mod exchange;
pub mod location;
pub mod manner;
pub mod model;
pub mod path;
pub mod plan;
pub mod protect;
pub mod rename;
pub mod rules;
pub mod store;
pub mod system;
pub mod templates;
pub mod text;
pub mod vault;
pub mod xml;

pub use error::{Error, Result};
