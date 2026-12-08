//! The text files under `runtime/`, packed into one stream at build time by `build.rs`. The
//! binary holds only the packed bytes. Reading a file inflates the stream, which is cheap for
//! the few reads that happen (install, the built-in theme and config, the guide).

include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

/// The text of the bundled file at `path`, relative to `runtime/`, such as `guide.md` or
/// `queries/rust.scm`. `None` when there is no such file.
pub fn text(path: &str) -> Option<String> {
    let (_, offset, len) = INDEX.iter().find(|(name, _, _)| *name == path)?;
    let joined = miniz_oxide::inflate::decompress_to_vec(PACKED).ok()?;
    let bytes = joined.get(*offset..offset + len)?;
    String::from_utf8(bytes.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_bundled_file_reads_as_text() {
        assert!(!super::INDEX.is_empty());
        for (name, _, _) in super::INDEX {
            assert!(super::text(name).is_some(), "{name} does not read");
        }
    }
}
