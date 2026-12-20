//! The release this program was built as.
//!
//! The build script reads it (`PALMLINE_BUILD` where a build sets it, else the repository's
//! `VERSION` file), so a program built from source names the release its source was last
//! published as, the same as the release's own program: logs of both read alike.

/// The release name, as `2026.12.22`; "dev" only where the source has no `VERSION` file.
pub fn name() -> &'static str {
    match option_env!("PALMLINE_RELEASE_BUILT") {
        Some(name) if !name.is_empty() => name,
        _ => "dev",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_name_is_the_version_file_or_the_asked_build() {
        let name = super::name();
        assert!(!name.is_empty());
        assert_eq!(name, name.trim());
        let file = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../VERSION")).unwrap_or_default();
        let file = file.lines().next().unwrap_or("").trim();
        match option_env!("PALMLINE_BUILD").map(str::trim).filter(|asked| !asked.is_empty()) {
            Some(_) => {}
            None if !file.is_empty() => assert_eq!(name, file),
            None => assert_eq!(name, "dev"),
        }
    }
}
