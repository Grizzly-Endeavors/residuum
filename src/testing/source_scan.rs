//! Rules checked by reading the workspace's own source: the root crate's and
//! every workspace member's `src` and `tests`.
//!
//! The rules need to know which lines are test code, and a file is not split
//! cleanly at its first `#[cfg(test)]`: plenty of files put the attribute on a
//! `use` or an accessor near the top and carry on with production code. The
//! classifier here goes by module declarations and by the shape rustfmt gives
//! an item:
//! - A whole file is test code when it is under a `tests/` directory of a
//!   scanned root, or when a `#[cfg(test)] mod x;` (or a `mod x;` inside a test
//!   file) declares it.
//! - Elsewhere, a `#[cfg(test)]` or `#[cfg(any(test, feature = "test-support"))]`
//!   line covers the item after it (past any further attributes and comments).
//!   That item ends at its own line when the line ends in `;`, or at the first
//!   later line at the item's indentation that closes it (`}`, `)` or `]`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use regex::Regex;

/// Whether `line` is an attribute that makes the item after it test code: a
/// `#[cfg(test)]`, or the `test-support` gate, which compiles the same helpers
/// into another crate's test build.
fn is_test_gate(line: &str) -> bool {
    matches!(
        line.trim(),
        "#[cfg(test)]" | r#"#[cfg(any(test, feature = "test-support"))]"#
    )
}

/// A source file, its lines, and which of them are test code.
struct SourceFile {
    /// Relative to the repository root, with `/` separators.
    path: String,
    lines: Vec<String>,
    test: Vec<bool>,
}

impl SourceFile {
    /// Classifies `lines`. `test_file` says whether module declarations make
    /// the whole file test code.
    fn new(path: String, lines: Vec<String>, test_file: bool) -> Self {
        let in_literal = starts_inside_literal(&lines);
        let test = gated_lines(&lines, &in_literal, test_file);
        Self { path, lines, test }
    }

    /// The file's lines with their 1-based numbers, test code or not, with
    /// comments removed.
    fn code_lines(&self, want_test: bool) -> impl Iterator<Item = (usize, &str)> {
        self.lines
            .iter()
            .zip(&self.test)
            .enumerate()
            .filter(move |(_, (_, test))| **test == want_test)
            .filter_map(|(idx, (line, _))| without_comment(line).map(|code| (idx + 1, code)))
    }
}

/// The code on `line`, without a `//` comment; `None` for a comment line.
fn without_comment(line: &str) -> Option<&str> {
    if line.trim_start().starts_with("//") {
        return None;
    }
    // A ` //` with an even number of quotes before it starts a comment, not
    // the inside of a string literal.
    let mut search_from = 0;
    while let Some(found) = line.get(search_from..).and_then(|rest| rest.find(" //")) {
        let at = search_from + found;
        let before = line.get(..at).unwrap_or_default();
        if before.matches('"').count() % 2 == 0 {
            return Some(before);
        }
        search_from = at + 3;
    }
    Some(line)
}

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The `[workspace] members` the root manifest names; none when it has no
/// `[workspace]` table or no `members` key.
fn workspace_members(manifest: &toml::Table) -> Result<Vec<String>, String> {
    let Some(members) = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("members"))
    else {
        return Ok(Vec::new());
    };
    let Some(items) = members.as_array() else {
        return Err("[workspace] members must be an array of strings".to_string());
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| "[workspace] members must be an array of strings".to_string())
        })
        .collect()
}

/// The directories (relative to `root`) that `members` names. Only literal
/// paths and a trailing `/*` glob are supported; a `/*` glob matches each
/// directory under its prefix that holds a `Cargo.toml`.
fn member_dirs(root: &Path, members: &[String]) -> Result<Vec<String>, String> {
    let mut dirs = Vec::new();
    for member in members {
        if let Some(prefix) = member.strip_suffix("/*") {
            if prefix.contains(['*', '?', '[']) {
                return Err(format!(
                    "unsupported workspace member pattern {member:?}: only literal paths and trailing `/*` globs are supported"
                ));
            }
            let entries = std::fs::read_dir(root.join(prefix))
                .map_err(|err| format!("failed to list workspace member {member:?}: {err}"))?;
            let mut found = Vec::new();
            for entry in entries {
                let path = entry
                    .map_err(|err| format!("failed to list workspace member {member:?}: {err}"))?
                    .path();
                if path.join("Cargo.toml").is_file() {
                    found.push(relative(root, &path));
                }
            }
            found.sort();
            dirs.extend(found);
        } else if member.contains(['*', '?', '[']) {
            return Err(format!(
                "unsupported workspace member pattern {member:?}: only literal paths and trailing `/*` globs are supported"
            ));
        } else {
            dirs.push(member.clone());
        }
    }
    Ok(dirs)
}

/// The `src` and `tests` directories to scan, relative to the repository root:
/// the root's, then each workspace member's, keeping only those that exist.
fn scan_roots() -> Result<Vec<String>, String> {
    let root = crate_root();
    let manifest_path = root.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|err| format!("failed to read {}: {err}", manifest_path.display()))?;
    let manifest: toml::Table = toml::from_str(&text)
        .map_err(|err| format!("failed to parse {}: {err}", manifest_path.display()))?;
    let members = workspace_members(&manifest)?;
    let mut crate_dirs = vec![String::new()];
    crate_dirs.extend(member_dirs(&root, &members)?);
    let mut scanned = Vec::new();
    for crate_dir in &crate_dirs {
        for leaf in ["src", "tests"] {
            let dir = if crate_dir.is_empty() {
                leaf.to_string()
            } else {
                format!("{crate_dir}/{leaf}")
            };
            if root.join(&dir).is_dir() {
                scanned.push(dir);
            }
        }
    }
    Ok(scanned)
}

fn rust_files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files_under(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap()
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Leading spaces, the indentation rustfmt uses.
fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The file a `mod name;` in `declaring` refers to, if it exists.
fn module_file(declaring: &Path, name: &str) -> Option<PathBuf> {
    let parent = declaring.parent()?;
    let file_name = declaring.file_name()?.to_str()?;
    let dir = if matches!(file_name, "lib.rs" | "main.rs" | "mod.rs") {
        parent.to_path_buf()
    } else {
        parent.join(declaring.file_stem()?)
    };
    [
        dir.join(format!("{name}.rs")),
        dir.join(name).join("mod.rs"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// The index of the first line of the item that `#[cfg(test)]` at `at`
/// covers, past any further attributes, comments and blank lines.
fn item_start(lines: &[String], at: usize) -> usize {
    let mut idx = at + 1;
    while let Some(line) = lines.get(idx) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[") {
            // An attribute can span lines; skip to where its brackets close.
            let mut depth = 0_i32;
            while let Some(attr_line) = lines.get(idx) {
                depth += i32::try_from(attr_line.matches('[').count()).unwrap_or(0);
                depth -= i32::try_from(attr_line.matches(']').count()).unwrap_or(0);
                idx += 1;
                if depth <= 0 {
                    break;
                }
            }
        } else if trimmed.is_empty() || trimmed.starts_with("//") {
            idx += 1;
        } else {
            break;
        }
    }
    idx
}

/// Where the lexer stands at the end of a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lexed {
    Code,
    /// Inside `"..."`; a trailing `\` escapes the newline, which changes nothing here.
    Str,
    /// Inside `r#"..."#` with this many `#`.
    RawStr(usize),
    /// Inside `/* ... */`, nested this deep.
    BlockComment(usize),
}

/// For each line, whether it starts inside a string literal or block comment.
/// Such a line's indentation is the literal's content, not rustfmt's, so a `}`
/// at column 0 in an embedded shell script must not end the item around it.
fn starts_inside_literal(lines: &[String]) -> Vec<bool> {
    let mut state = Lexed::Code;
    let mut inside = Vec::with_capacity(lines.len());
    for line in lines {
        inside.push(state != Lexed::Code);
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while let Some(&c) = chars.get(i) {
            let next = chars.get(i + 1).copied();
            match state {
                Lexed::Code => match c {
                    '/' if next == Some('/') => break,
                    '/' if next == Some('*') => {
                        state = Lexed::BlockComment(1);
                        i += 1;
                    }
                    '"' => state = Lexed::Str,
                    'r' if !i
                        .checked_sub(1)
                        .and_then(|p| chars.get(p))
                        .is_some_and(|p| p.is_alphanumeric() || *p == '_') =>
                    {
                        let hashes = chars
                            .iter()
                            .skip(i + 1)
                            .take_while(|ch| **ch == '#')
                            .count();
                        if chars.get(i + 1 + hashes) == Some(&'"') {
                            state = Lexed::RawStr(hashes);
                            i += 1 + hashes;
                        }
                    }
                    '\'' => {
                        // A char literal ('"', '\'', '\u{7f}'); a lifetime has no closing quote.
                        if next == Some('\\') {
                            if let Some(close) = chars.iter().skip(i + 2).position(|ch| *ch == '\'')
                            {
                                i += 2 + close;
                            }
                        } else if chars.get(i + 2) == Some(&'\'') {
                            i += 2;
                        }
                    }
                    _ => {}
                },
                Lexed::Str => match c {
                    '\\' => i += 1,
                    '"' => state = Lexed::Code,
                    _ => {}
                },
                Lexed::RawStr(hashes) => {
                    if c == '"'
                        && chars
                            .iter()
                            .skip(i + 1)
                            .take(hashes)
                            .filter(|ch| **ch == '#')
                            .count()
                            == hashes
                    {
                        state = Lexed::Code;
                        i += hashes;
                    }
                }
                Lexed::BlockComment(depth) => {
                    if c == '*' && next == Some('/') {
                        state = if depth == 1 {
                            Lexed::Code
                        } else {
                            Lexed::BlockComment(depth - 1)
                        };
                        i += 1;
                    } else if c == '/' && next == Some('*') {
                        state = Lexed::BlockComment(depth + 1);
                        i += 1;
                    }
                }
            }
            i += 1;
        }
    }
    inside
}

/// The index of the last line of the item starting at `start`.
fn item_end(lines: &[String], in_literal: &[bool], start: usize) -> usize {
    let Some(first) = lines.get(start) else {
        return start;
    };
    if first.trim_end().ends_with(';') {
        return start;
    }
    let item_indent = indent(first);
    for (idx, line) in lines.iter().enumerate().skip(start + 1) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || in_literal.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let line_indent = indent(line);
        if line_indent < item_indent {
            return idx - 1;
        }
        if line_indent == item_indent {
            if trimmed.starts_with(['}', ')', ']']) {
                return idx;
            }
            if !trimmed.starts_with("where") && !trimmed.starts_with('{') {
                return idx - 1;
            }
        }
    }
    lines.len().saturating_sub(1)
}

/// For each line, whether a test gate covers it: every line when `whole_file`
/// is set, else the lines of each item a test gate line precedes.
fn gated_lines(lines: &[String], in_literal: &[bool], whole_file: bool) -> Vec<bool> {
    let mut flags = vec![whole_file; lines.len()];
    if whole_file {
        return flags;
    }
    let mut idx = 0;
    while idx < lines.len() {
        if lines.get(idx).is_some_and(|line| is_test_gate(line)) {
            let end = item_end(lines, in_literal, item_start(lines, idx));
            for flag in flags.iter_mut().take(end + 1).skip(idx) {
                *flag = true;
            }
            idx = end + 1;
        } else {
            idx += 1;
        }
    }
    flags
}

/// The files that are test code throughout: each file under one of `test_dirs`,
/// each file a `mod x;` after a test gate line declares, and everything a test
/// file declares, until nothing new turns up.
fn test_files(
    contents: &BTreeMap<PathBuf, Vec<String>>,
    test_dirs: &[PathBuf],
) -> BTreeSet<PathBuf> {
    let mod_decl = Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z0-9_]+)\s*;").unwrap();
    let mut found: BTreeSet<PathBuf> = contents
        .keys()
        .filter(|path| test_dirs.iter().any(|dir| path.starts_with(dir)))
        .cloned()
        .collect();
    let mut pending: Vec<PathBuf> = Vec::new();
    for (path, lines) in contents {
        for (idx, line) in lines.iter().enumerate() {
            if !is_test_gate(line) {
                continue;
            }
            let start = item_start(lines, idx);
            if let Some(name) = lines.get(start).and_then(|item| mod_decl.captures(item))
                && let Some(file) = module_file(path, &name[1])
                && found.insert(file.clone())
            {
                pending.push(file);
            }
        }
    }
    pending.extend(found.iter().cloned());
    while let Some(path) = pending.pop() {
        let Some(lines) = contents.get(&path) else {
            continue;
        };
        for line in lines {
            if let Some(name) = mod_decl.captures(line)
                && let Some(file) = module_file(&path, &name[1])
                && found.insert(file.clone())
            {
                pending.push(file);
            }
        }
    }
    found
}

/// Every Rust file in the scanned roots, classified.
fn crate_sources() -> Vec<SourceFile> {
    let root = crate_root();
    let mut paths = Vec::new();
    let mut test_dirs = Vec::new();
    for dir in scan_roots().expect("failed to read the workspace members") {
        let abs = root.join(&dir);
        rust_files_under(&abs, &mut paths);
        if abs.file_name().is_some_and(|name| name == "tests") {
            test_dirs.push(abs);
        }
    }
    paths.sort();
    let contents: BTreeMap<PathBuf, Vec<String>> = paths
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            (path.clone(), text.lines().map(str::to_string).collect())
        })
        .collect();
    let test_code = test_files(&contents, &test_dirs);
    contents
        .into_iter()
        .map(|(path, lines)| {
            let test_file = test_code.contains(&path);
            SourceFile::new(relative(&root, &path), lines, test_file)
        })
        .collect()
}

/// Files whose test code may wait on the clock: the waits that everything
/// else goes through.
const WAIT_HELPERS: &[&str] = &[
    "crates/core/src/testing/wait.rs",
    "crates/core/src/testing/clock.rs",
    "src/testing/source_scan.rs",
];

/// Test code where the clock is the stimulus rather than a guess, as `(file, count)`.
const WALL_CLOCK_ALLOWED: &[(&str, usize)] = &[
    // `Drop` removes the workspace while detached session and checkpoint writers may still be
    // finishing; teardown is synchronous with nothing to await, so removal retries between pauses.
    ("tests/it/a2a_server.rs", 1),
    // `Step::Pause` is a scripted network stall used to test stream idle timeouts.
    ("crates/inference/src/test_support.rs", 1),
    // Runs the real binary briefly to verify it starts without panicking; no event to await.
    ("tests/it/smoke.rs", 1),
];

/// A wall-clock wait in test code: a sleep, a timeout, an import that brings
/// one in under a bare name, a bare call to one, or a wiremock reply delay.
fn wall_clock_wait() -> Regex {
    Regex::new(concat!(
        r"\b(?:time::(?:sleep|sleep_until|timeout|timeout_at)|thread::sleep)\b",
        r"|\.set_delay\(",
        r"|^\s*use\s+(?:tokio::time|std::thread)\b.*\b(?:sleep|sleep_until|timeout|timeout_at)\b",
        r"|(?:^|[^:.\w])(?:sleep|sleep_until|timeout|timeout_at)\(",
    ))
    .unwrap()
}

/// Each file's wall-clock waits in test code, as `(line, code)`.
fn wall_clock_waits(sources: &[SourceFile]) -> BTreeMap<String, Vec<(usize, String)>> {
    let pattern = wall_clock_wait();
    let mut found: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for file in sources {
        if WAIT_HELPERS.contains(&file.path.as_str()) {
            continue;
        }
        for (number, code) in file.code_lines(true) {
            if code.trim_start().starts_with("fn ") || code.contains(" fn ") {
                // Declaring a helper named `timeout` isn't waiting.
                continue;
            }
            for _ in pattern.find_iter(code) {
                found
                    .entry(file.path.clone())
                    .or_default()
                    .push((number, code.trim().to_string()));
            }
        }
    }
    found
}

/// The code that assembles a model request, or sets the tools it offers. An
/// entry ending in `/` covers every file under that directory; any other entry
/// is one file. A `HashMap` or `HashSet` iterates in an order that changes from
/// process to process, so a request built from one changes its bytes between
/// runs and misses the provider's prompt cache.
const REQUEST_ORDER_PATHS: &[&str] = &[
    "crates/agent/src/",
    "crates/tools/src/registration.rs",
    "crates/tools/src/main_tools.rs",
    "crates/tools/src/registry.rs",
    "crates/mcp/src/registry.rs",
    "crates/inference/src/providers/",
];

/// Whether the `REQUEST_ORDER_PATHS` entry `entry` covers the file `path`.
fn request_order_covers(entry: &str, path: &str) -> bool {
    if entry.ends_with('/') {
        path.starts_with(entry)
    } else {
        path == entry
    }
}

/// An unordered collection, by name.
fn unordered_collection() -> Regex {
    Regex::new(r"\b(?:HashMap|HashSet)\b").unwrap()
}

/// Each request-order file's production lines that name an unordered
/// collection, as `(line, code)`.
fn unordered_collections_in_request_code(
    sources: &[SourceFile],
) -> BTreeMap<String, Vec<(usize, String)>> {
    let pattern = unordered_collection();
    let mut found: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for file in sources {
        if !REQUEST_ORDER_PATHS
            .iter()
            .any(|entry| request_order_covers(entry, &file.path))
        {
            continue;
        }
        for (number, code) in file.code_lines(false) {
            if pattern.is_match(code) {
                found
                    .entry(file.path.clone())
                    .or_default()
                    .push((number, code.trim().to_string()));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An agent's tasks must carry its `agent` log field, and `tokio::spawn`
    /// starts a task with no tracing span. Production code spawns through
    /// `crate::util::spawn_in_span` and its siblings; this fails when a bare
    /// spawn slips back in.
    #[test]
    fn no_bare_spawns_outside_the_span_preserving_helpers() {
        let bare = [
            "tokio::spawn(",
            "tokio::task::spawn(",
            "tokio::task::spawn_blocking(",
            "std::thread::spawn(",
        ];
        let mut offenders = Vec::new();
        for file in crate_sources() {
            if file.path == "crates/core/src/util/spawn.rs" {
                continue;
            }
            for (number, code) in file.code_lines(false) {
                if bare.iter().any(|call| code.contains(call)) {
                    offenders.push(format!("{}:{number}", file.path));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use crate::util::spawn_in_span / spawn_blocking_in_span so spawned tasks keep the agent span: {offenders:?}"
        );
    }

    /// Test code waits on the event it checks, through `crate::testing`,
    /// except for the explicit stimulus cases listed in `WALL_CLOCK_ALLOWED`.
    #[test]
    fn test_code_waits_on_events_not_elapsed_time() {
        let found = wall_clock_waits(&crate_sources());
        let listed: BTreeMap<&str, usize> = WALL_CLOCK_ALLOWED.iter().copied().collect();
        let mut problems = String::new();
        for (path, waits) in &found {
            let count = waits.len();
            match listed.get(path.as_str()) {
                None => {
                    for (number, code) in waits {
                        writeln!(problems, "{path}:{number}: {code}").unwrap();
                    }
                }
                Some(&allowed) if count > allowed => {
                    writeln!(
                        problems,
                        "{path} has {count} wall-clock waits where {allowed} are listed; the new one should wait on an event instead:"
                    )
                    .unwrap();
                    for (number, code) in waits {
                        writeln!(problems, "  {path}:{number}: {code}").unwrap();
                    }
                }
                Some(&allowed) if count < allowed => {
                    writeln!(
                        problems,
                        "{path} is down to {count} wall-clock waits: lower its entry in WALL_CLOCK_ALLOWED in src/testing/source_scan.rs from {allowed} to {count}"
                    )
                    .unwrap();
                }
                Some(_) => {}
            }
        }
        for (path, _) in listed
            .iter()
            .filter(|(path, _)| !found.contains_key(**path))
        {
            writeln!(
                problems,
                "{path} has no wall-clock waits left (or is gone): remove its entry from WALL_CLOCK_ALLOWED in src/testing/source_scan.rs"
            )
            .unwrap();
        }
        assert!(
            problems.is_empty(),
            "test code waits on elapsed time. Wait on the event instead, with residuum_core::testing::wait (channels, watches, polled conditions under one hang guard), residuum_core::testing::gate (hold a call open until the test releases it) or residuum_core::testing::clock (a paused clock, for code with no real I/O); CONTRIBUTING.md, \"Waiting in tests\", says which fits where.\n{problems}"
        );
    }

    /// Model-request code iterates in a fixed order: an unordered collection in
    /// its production code would reorder the request between processes.
    #[test]
    fn request_assembly_code_names_no_unordered_collection() {
        let sources = crate_sources();
        for entry in REQUEST_ORDER_PATHS {
            assert!(
                sources
                    .iter()
                    .any(|file| request_order_covers(entry, &file.path)),
                "{entry} names no scanned source file (a rename left it behind?)"
            );
        }
        let mut problems = String::new();
        for (path, lines) in unordered_collections_in_request_code(&sources) {
            for (number, code) in lines {
                writeln!(problems, "{path}:{number}: {code}").unwrap();
            }
        }
        assert!(
            problems.is_empty(),
            "code that builds a model request or sets its tools names an unordered collection (file:line below). A HashMap or HashSet iterates in an order that changes between processes, so the request's bytes change and miss the provider's prompt cache. Use BTreeMap or BTreeSet, whose iteration order is fixed. If an entry in REQUEST_ORDER_PATHS (src/testing/source_scan.rs) holds code that never feeds a model request, narrow that entry and say why in its comment.\n{problems}"
        );
    }

    #[test]
    fn the_unordered_collection_rule_matches_names_and_nothing_else() {
        let pattern = unordered_collection();
        for named in [
            "use std::collections::HashMap;",
            "let seen: HashSet<&str> = HashSet::new();",
            "let env = std::collections::HashMap::new();",
        ] {
            assert!(
                pattern.is_match(named),
                "{named:?} names an unordered collection"
            );
        }
        for other in [
            "let env: BTreeMap<String, String> = BTreeMap::new();",
            "struct HashMapish;",
            "let my_hashset_count = 0;",
        ] {
            assert!(
                !pattern.is_match(other),
                "{other:?} names no unordered collection"
            );
        }
        assert!(request_order_covers(
            "crates/agent/src/context/",
            "crates/agent/src/context/mod.rs"
        ));
        assert!(!request_order_covers(
            "crates/agent/src/turn.rs",
            "crates/agent/src/turn_conversation_tests.rs"
        ));
        for covered in [
            "crates/agent/src/turn.rs",
            "crates/tools/src/registration.rs",
            "crates/tools/src/main_tools.rs",
            "crates/tools/src/registry.rs",
        ] {
            assert!(
                REQUEST_ORDER_PATHS
                    .iter()
                    .any(|entry| request_order_covers(entry, covered)),
                "{covered} assembles or sets the tools of a model request, so it is scanned"
            );
        }
    }

    /// The root package makes HTTP requests only to the hub on this machine,
    /// and a client that picks up `HTTP_PROXY` sends them to the proxy
    /// instead, which can't reach the hub and answers in its place. Every
    /// client there is built from `local_hub_client`, which turns the proxy off.
    #[test]
    fn the_cli_builds_its_hub_clients_without_a_proxy() {
        const BUILDER: &str = "src/commands/hub_client.rs";
        let pattern =
            Regex::new(r"reqwest::Client::(?:new|builder)\(|\bClient::(?:new|builder)\(").unwrap();
        let mut problems = String::new();
        for file in crate_sources() {
            let root_package = file.path.starts_with("src/") || file.path.starts_with("tests/");
            if !root_package || file.path == BUILDER {
                continue;
            }
            for (number, code) in file.code_lines(false) {
                if pattern.is_match(code) {
                    writeln!(problems, "{}:{number}: {}", file.path, code.trim()).unwrap();
                }
            }
        }
        assert!(
            problems.is_empty(),
            "build the root package's HTTP clients with commands::hub_client::local_hub_client, which ignores proxy settings for requests to the local hub.\n{problems}"
        );
    }

    #[test]
    fn lines_inside_strings_and_block_comments_are_marked() {
        let lines: Vec<String> = [
            r##"let script = r#"#!/bin/sh"##,
            "}",
            r##""#;"##,
            r#"let quote = '"';"#,
            "let s = \"two",
            "lines\";",
            "/* outer /* inner */",
            "still */",
            "fn after<'a>() {}",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(
            starts_inside_literal(&lines),
            [false, true, true, false, false, true, false, true, false]
        );
    }

    #[test]
    fn the_wall_clock_rule_matches_waits_and_nothing_else() {
        let pattern = wall_clock_wait();
        for wait in [
            "tokio::time::sleep(Duration::from_millis(5)).await;",
            "time::sleep_until(deadline).await;",
            "tokio::time::timeout(WAIT, rx.recv()).await",
            "std::thread::sleep(Duration::from_millis(5));",
            "use tokio::time::{Duration, timeout};",
            "sleep(Duration::from_millis(5)).await;",
            "ResponseTemplate::new(200).set_delay(delay)",
        ] {
            assert!(pattern.is_match(wait), "{wait:?} is a wall-clock wait");
        }
        for not_wait in [
            "tokio::time::advance(Duration::from_secs(1)).await;",
            "let deadline = tokio::time::Instant::now() + WAIT;",
            "reqwest::Client::builder().timeout(Duration::from_secs(5))",
            "self.runtime::sleep_count",
            "const STOP_TIMEOUT: Duration = Duration::from_secs(1);",
        ] {
            assert!(
                !pattern.is_match(not_wait),
                "{not_wait:?} is not a wall-clock wait"
            );
        }
    }
}
