//! Function names for MCP tools: `mcp__<server>__<tool>`, limited to what the
//! model API accepts (`[A-Za-z0-9_-]`, at most 64 characters).

use std::collections::HashSet;

use sha2::{Digest, Sha256};

/// Every MCP function name starts with this.
pub const PREFIX: &str = "mcp__";

/// The longest function name the model API accepts.
const MAX_LEN: usize = 64;

/// Hex digits of the hash that keeps shortened or clashing names apart.
const HASH_LEN: usize = 8;

/// `text` with every character outside `[A-Za-z0-9_-]` replaced by `_`.
fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A function name for `tool` on `server`, unique among `taken`, which it is
/// added to. Names that are too long or already taken end in a short hash of
/// the real names.
pub fn function_name(server: &str, tool: &str, taken: &mut HashSet<String>) -> String {
    let plain = format!("{PREFIX}{}__{}", sanitize(server), sanitize(tool));
    if plain.len() <= MAX_LEN && !taken.contains(&plain) {
        taken.insert(plain.clone());
        return plain;
    }
    let digest = Sha256::digest(format!("{server}\0{tool}").as_bytes());
    let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    // `plain` is ASCII, so any byte index is a character boundary.
    let stem = &plain[..plain.len().min(MAX_LEN - HASH_LEN - 1)];
    let mut name = format!("{stem}_{}", &hash[..HASH_LEN]);
    // Two tools with the same hash prefix: practically never, but stay unique.
    let mut n = 1;
    while taken.contains(&name) {
        let suffix = format!("_{n}");
        name = format!(
            "{}{suffix}",
            &name[..name.len().min(MAX_LEN - suffix.len())]
        );
        n += 1;
    }
    taken.insert(name.clone());
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(name: &str) -> bool {
        name.len() <= MAX_LEN
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    }

    #[test]
    fn names_tools_by_server() {
        let mut taken = HashSet::new();
        assert_eq!(
            function_name("github", "create_issue", &mut taken),
            "mcp__github__create_issue"
        );
        assert_eq!(
            function_name("my server", "files.read", &mut taken),
            "mcp__my_server__files_read"
        );
        assert_eq!(function_name("ünï", "a-b", &mut taken), "mcp___n___a-b");
    }

    #[test]
    fn keeps_names_short_and_unique() {
        let mut taken = HashSet::new();
        let long = "x".repeat(100);
        let a = function_name("server", &long, &mut taken);
        let b = function_name("server", &format!("{long}y"), &mut taken);
        assert!(valid(&a) && valid(&b), "{a} {b}");
        assert_eq!(a.len(), MAX_LEN);
        assert_ne!(a, b);

        // Different real names that sanitize the same way.
        let c = function_name("s", "a.b", &mut taken);
        let d = function_name("s", "a b", &mut taken);
        assert_eq!(c, "mcp__s__a_b");
        assert!(valid(&d) && d != c, "{d}");

        // The same tool always gets the same name.
        let again = function_name("server", &long, &mut HashSet::new());
        assert_eq!(again, a);
    }
}
