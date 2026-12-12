//! RESTful helpers: scaffold a CRUD folder for a resource.
//! STUB: implemented by the REST workstream.

use crate::model::Folder;

/// A folder with List/Get/Create/Replace/Update/Delete requests for `resource` under `base_url`.
pub fn crud_folder(resource: &str, base_url: &str) -> Folder {
    let _ = base_url;
    Folder::new(resource)
}
