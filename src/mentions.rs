//! `@path` file mentions: tab completion and prompt expansion.
//!
//! A token starting with `@` is a file mention. On submit, each existing file
//! is read (bounded per file and in total) and appended to the prompt as a
//! plain-text context block; the chat transcript still shows what the user
//! typed. Missing paths are left in the prompt untouched for Lobotomy Labs's own tools.

use std::path::Path;

use unicode_width::UnicodeWidthStr;

/// Upper bounds for attached file content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MentionLimits {
    /// Maximum bytes read from one file.
    pub per_file: usize,
    /// Maximum bytes read across all mentions in one message.
    pub total: usize,
}

impl Default for MentionLimits {
    fn default() -> Self {
        Self { per_file: 16 * 1024, total: 48 * 1024 }
    }
}

/// List completion candidates for a partial path typed after `@`.
///
/// Returns paths relative to `cwd`; directories end with `/`. Hidden entries
/// are only offered when the typed name itself starts with `.`.
pub fn complete_paths(cwd: &Path, typed: &str) -> Vec<String> {
    let (dir_part, name_part) = match typed.rfind('/') {
        Some(i) => (&typed[..=i], &typed[i + 1..]),
        None => ("", typed),
    };
    let base = if dir_part.is_empty() { cwd.to_path_buf() } else { cwd.join(dir_part.trim_end_matches('/')) };
    let Ok(rd) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let show_hidden = name_part.starts_with('.');
    let mut names: Vec<String> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        if !name.starts_with(name_part) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let suffix = if is_dir { "/" } else { "" };
        names.push(format!("{dir_part}{name}{suffix}"));
    }
    names.sort();
    names.truncate(64);
    names
}

/// Split a message into whitespace-separated tokens, keeping byte offsets.
fn token_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                out.push((s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((s, text.len()));
    }
    out
}

/// Read one mention path, capped at `limit` bytes, on a UTF-8 boundary.
fn read_bounded(path: &Path, limit: usize) -> Option<(String, bool)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let truncated = bytes.len() > limit;
    let mut cut = limit.min(bytes.len());
    while cut > 0 && std::str::from_utf8(&bytes[..cut]).is_err() {
        cut -= 1;
    }
    let text = String::from_utf8_lossy(&bytes[..cut]).to_string();
    Some((text, truncated))
}

/// Expand `@path` tokens by appending the contents of existing files.
///
/// The returned prompt is the original text followed by a context block when
/// at least one file was attached; otherwise the original text is returned
/// unchanged.
pub fn expand_mentions(cwd: &Path, text: &str, limits: MentionLimits) -> String {
    let mut context = String::new();
    let mut used = 0usize;
    let mut attached = 0usize;
    for (s, e) in token_spans(text) {
        let token = &text[s..e];
        let Some(rel) = token.strip_prefix('@') else {
            continue;
        };
        if rel.is_empty() || rel == "@" {
            continue;
        }
        if used >= limits.total {
            break;
        }
        let path = cwd.join(rel);
        let budget = limits.per_file.min(limits.total - used);
        let Some((content, truncated)) = read_bounded(&path, budget) else {
            continue;
        };
        attached += 1;
        used += content.len();
        context.push_str(&format!("--- @{rel} ---\n"));
        context.push_str(&content);
        if !content.ends_with('\n') {
            context.push('\n');
        }
        if truncated {
            context.push_str(&format!("[truncated at {budget} bytes]\n"));
        }
        context.push_str(&format!("--- end @{rel} ---\n"));
    }
    if attached == 0 {
        return text.to_string();
    }
    format!("{text}\n\n[attached files]\n{context}[end attached files]\n")
}

/// Short display width helper used by the picker tests.
pub fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lobotomy-tui-mentions-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("README.md"), "# demo\nhello mention\n").unwrap();
        fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.join(".hidden"), "secret\n").unwrap();
        dir
    }

    #[test]
    fn completes_top_level_paths() {
        let dir = scratch("complete");
        let all = complete_paths(&dir, "");
        assert!(all.contains(&"README.md".to_string()));
        assert!(all.contains(&"src/".to_string()));
        assert!(!all.iter().any(|n| n.starts_with(".hidden")), "hidden skipped: {all:?}");
        let some = complete_paths(&dir, "RE");
        assert_eq!(some, vec!["README.md".to_string()]);
        let nested = complete_paths(&dir, "src/m");
        assert_eq!(nested, vec!["src/main.rs".to_string()]);
        let hidden = complete_paths(&dir, ".");
        assert!(hidden.contains(&".hidden".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expands_existing_file() {
        let dir = scratch("expand");
        let out = expand_mentions(&dir, "look at @README.md please", MentionLimits::default());
        assert!(out.starts_with("look at @README.md please\n\n[attached files]\n"));
        assert!(out.contains("--- @README.md ---\n# demo\nhello mention\n"));
        assert!(out.contains("--- end @README.md ---"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_path_leaves_prompt_unchanged() {
        let dir = scratch("missing");
        let input = "check @nope.txt now";
        let out = expand_mentions(&dir, input, MentionLimits::default());
        assert_eq!(out, input);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_mention_is_ignored() {
        let dir = scratch("dir");
        let input = "look at @src";
        assert_eq!(expand_mentions(&dir, input, MentionLimits::default()), input);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounds_per_file_and_total() {
        let dir = scratch("bounds");
        fs::write(dir.join("big.txt"), "x".repeat(500)).unwrap();
        let limits = MentionLimits { per_file: 100, total: 110 };
        let out = expand_mentions(&dir, "read @big.txt and @README.md", limits);
        assert!(out.contains("[truncated at 100 bytes]"));
        assert!(out.contains("xxxxxxxxxx"));
        // README is 20 bytes; only 10 bytes of total budget remain for it.
        assert!(out.contains("[truncated at 10 bytes]"), "{out}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unicode_truncation_stays_valid() {
        let dir = scratch("unicode");
        fs::write(dir.join("u.txt"), "éééééé").unwrap(); // 2 bytes each
        let limits = MentionLimits { per_file: 5, total: 5 };
        let out = expand_mentions(&dir, "@u.txt", limits);
        assert!(out.contains("éé"), "{out}");
        assert!(out.contains("[truncated at 5 bytes]"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_spans_cover_unicode() {
        let spans = token_spans("a @é b");
        assert_eq!(spans.len(), 3);
        assert_eq!(display_width("é"), 1);
    }
}
