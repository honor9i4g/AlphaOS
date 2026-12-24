//! 500 general AlphaOS custom command names.
//!
//! `tools/aos_commands.tsv` maps each custom AlphaOS name to an existing
//! AlphaOS ACC handler where the capability is implemented; unmapped names
//! return `ENOTSUP`. No Linux commands, names, or ABI are used.

const CATALOG: &str = include_str!("../../tools/aos_commands.tsv");

fn lookup(name: &str) -> Option<Option<&'static str>> {
    for line in CATALOG.lines() {
        let mut parts = line.split('\t');
        let key = parts.next()?;
        if key == name {
            return Some(parts.next().filter(|s| !s.is_empty()));
        }
    }
    None
}

/// Dispatch a custom AlphaOS name. Returns `None` if the key is not in the
/// 500-name catalog, so the normal ACC dispatcher can handle it.
pub fn dispatch(line: &str) -> Option<Result<alloc::string::String, &'static str>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let key = parts.next()?;
    let mapped = lookup(key)?;
    let Some(command) = mapped else {
        return Some(Err("ENOTSUP"));
    };
    let rest = parts.collect::<alloc::vec::Vec<&str>>().join(" ");
    let full = if rest.is_empty() {
        alloc::string::String::from(command)
    } else {
        alloc::format!("{} {}", command, rest)
    };
    Some(crate::alpha_cmd::dispatch(&full))
}
