// The Helix highlight queries are the bundled files `runtime/queries/helix/NAME/highlights.scm`.
// A query exists exactly when its file does.
pub(super) fn get(name: &str) -> Option<String> {
    crate::bundled::text(&format!("queries/helix/{name}/highlights.scm"))
}

pub(super) fn get_lu(_name: &str) -> Option<String> {
    None
}
