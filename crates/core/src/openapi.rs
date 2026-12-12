//! OpenAPI 3.x / Swagger 2.0 (JSON or YAML) import into a collection.
//! STUB: implemented by the REST workstream.

use crate::error::{CoreError, Result};
use crate::model::Collection;

/// Whether `text` looks like an OpenAPI/Swagger document.
pub fn detect(text: &str) -> bool {
    let t = text.trim_start();
    t.contains("\"openapi\"") || t.contains("\"swagger\"") || t.starts_with("openapi:") || t.starts_with("swagger:")
}

/// Convert an OpenAPI/Swagger document into a collection (one folder per tag).
pub fn import(_text: &str) -> Result<Collection> {
    Err(CoreError::Invalid("OpenAPI import is not implemented yet".into()))
}
