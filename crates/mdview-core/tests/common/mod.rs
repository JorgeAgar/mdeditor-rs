//! Helpers shared by the integration tests (not part of the library).

pub mod dump;
pub mod invariants;
pub mod langs;

use std::collections::BTreeSet;

#[allow(dead_code)]
pub fn source_section<'a>(src: &'a str, from: &str, to: &str) -> &'a str {
    let start = src
        .find(from)
        .unwrap_or_else(|| panic!("{from:?} not found"));
    let end = start + src[start..].find(to).unwrap();
    &src[start..end]
}

#[allow(dead_code)]
pub fn collect_quoted(mut rest: &str, out: &mut BTreeSet<String>) {
    while let Some(i) = rest.find('"') {
        let end = rest[i + 1..].find('"').unwrap();
        out.insert(rest[i + 1..i + 1 + end].replace("\\\\", "\\"));
        rest = &rest[i + end + 2..];
    }
}
