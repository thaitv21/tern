//! Core of Postman-Rust: data model, variables, storage, import/export. No network, no UI.

pub mod codegen;
pub mod curl;
pub mod error;
pub mod history;
pub mod model;
pub mod openapi;
pub mod postman;
pub mod resolve;
pub mod rest;
pub mod settings;
pub mod slug;
pub mod storage;
pub mod url_util;
pub mod vars;

pub use error::{CoreError, Result};
pub use model::*;
