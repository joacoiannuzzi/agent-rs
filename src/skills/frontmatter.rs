//! A small, forgiving reader for the YAML frontmatter at the top of SKILL.md.
//! Only top-level scalar keys are read (`name`, `description` and the like);
//! nested maps and lists are skipped. Handles plain, quoted, folded (`>`) and
//! literal (`|`) values, including ones that continue over several lines.

use std::collections::HashMap;

/// A SKILL.md split into its frontmatter values and its Markdown body.
#[derive(Debug, Default, PartialEq)]
pub struct Document {
    /// Top-level keys with scalar values.
    pub fields: HashMap<String, String>,
    pub body: String,
}

impl Document {
    /// A field's value, if present and not blank.
    pub fn field(&self, key: &str) -> Option<&str> {
        self.fields
            .get(key)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
    }
}

/// Splits `text` into frontmatter and body. A file without frontmatter is all
/// body; frontmatter that is never closed is an error.
pub fn parse(text: &str) -> Result<Document, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n");
    let mut lines = text.split('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return Ok(Document {
            fields: HashMap::new(),
            body: text.trim_start_matches('\n').to_owned(),
        });
    }
    let mut header = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        let end = line.trim_end();
        if end == "---" || end == "..." {
            closed = true;
            break;
        }
        header.push(line);
    }
    if !closed {
        return Err("the frontmatter starts with `---` but never ends with another `---`".into());
    }
    let body = lines.collect::<Vec<_>>().join("\n");
    Ok(Document {
        fields: fields(&header),
        body: body.trim_start_matches('\n').to_owned(),
    })
}

/// The top-level scalar keys in the frontmatter lines.
fn fields(lines: &[&str]) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let Some((key, rest)) = top_level_key(line) else {
            continue;
        };
        // Lines that belong to this key: indented ones and blanks between them.
        let mut block = Vec::new();
        while i < lines.len() && (lines[i].trim().is_empty() || is_indented(lines[i])) {
            block.push(lines[i]);
            i += 1;
        }
        while block.last().is_some_and(|l| l.trim().is_empty()) {
            block.pop();
        }
        if let Some(value) = scalar(rest.trim(), &block) {
            fields.insert(key.to_owned(), value);
        }
    }
    fields
}

/// `key: rest` for a line that starts at column 0 and isn't a comment or list item.
fn top_level_key(line: &str) -> Option<(&str, &str)> {
    if is_indented(line) || line.starts_with('#') || line.starts_with('-') {
        return None;
    }
    let (key, rest) = line.split_once(':')?;
    let key = key.trim();
    let key = key
        .strip_prefix('"')
        .and_then(|k| k.strip_suffix('"'))
        .or_else(|| key.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')))
        .unwrap_or(key);
    if key.is_empty() || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    Some((key, rest))
}

fn is_indented(line: &str) -> bool {
    line.starts_with([' ', '\t'])
}

/// A scalar value from the text after `key:` and the indented lines under it.
/// `None` for nested maps and lists.
fn scalar(first: &str, block: &[&str]) -> Option<String> {
    if let Some(style) = first.strip_prefix(['|', '>']) {
        let literal = first.starts_with('|');
        let keep_end = style.contains('+');
        return Some(block_scalar(block, literal, keep_end));
    }
    if first.starts_with('"') || first.starts_with('\'') {
        let mut text = first.to_owned();
        for line in block {
            text.push('\n');
            text.push_str(line);
        }
        return Some(quoted(&text));
    }
    let first = strip_comment(first);
    if first.is_empty() {
        // Nested map or list, or a plain value that starts on the next line.
        let nested = block.iter().map(|l| l.trim()).find(|l| !l.is_empty());
        match nested {
            None => return Some(String::new()),
            Some(l) if l.starts_with('-') || top_level_key(l).is_some() => return None,
            Some(_) => {}
        }
    }
    if first.starts_with(['[', '{']) {
        return None;
    }
    // A plain value: continuation lines are folded with spaces.
    let mut parts: Vec<&str> = Vec::new();
    if !first.is_empty() {
        parts.push(first);
    }
    parts.extend(block.iter().map(|l| strip_comment(l.trim())));
    Some(fold(&parts))
}

/// Joins lines with spaces; a blank line becomes a line break.
fn fold(lines: &[&str]) -> String {
    let mut out = String::new();
    let mut pending_break = false;
    for line in lines {
        if line.is_empty() {
            pending_break = true;
            continue;
        }
        if !out.is_empty() {
            out.push(if pending_break { '\n' } else { ' ' });
        }
        out.push_str(line);
        pending_break = false;
    }
    out
}

/// A `|` or `>` block: its lines with the common indentation removed.
fn block_scalar(block: &[&str], literal: bool, keep_end: bool) -> String {
    let indent = block
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let lines: Vec<&str> = block
        .iter()
        .map(|l| l.get(indent..).unwrap_or("").trim_end())
        .collect();
    let mut text = if literal {
        lines.join("\n")
    } else {
        fold(&lines)
    };
    if keep_end {
        text.push('\n');
    }
    text
}

/// A single- or double-quoted value, which may span lines.
fn quoted(text: &str) -> String {
    let mut chars = text.chars();
    let quote = chars.next().unwrap_or('"');
    let mut raw = String::new();
    let mut escaped = false;
    let mut chars = chars.peekable();
    while let Some(c) = chars.next() {
        if quote == '"' {
            if escaped {
                raw.push(match c {
                    'n' => '\n',
                    't' => '\t',
                    '0' => '\0',
                    other => other,
                });
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
        } else if c == '\'' && chars.peek() == Some(&'\'') {
            chars.next();
            raw.push('\'');
            continue;
        }
        if c == quote {
            break;
        }
        raw.push(c);
    }
    // Line breaks inside quotes fold to spaces, like plain values.
    let lines: Vec<&str> = raw.split('\n').map(str::trim).collect();
    if lines.len() == 1 {
        return raw;
    }
    fold(&lines)
}

/// A plain value without a trailing ` # comment`.
fn strip_comment(value: &str) -> &str {
    match value.find(" #") {
        Some(at) => value[..at].trim_end(),
        None if value.starts_with('#') => "",
        None => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        parse(text).unwrap()
    }

    #[test]
    fn reads_plain_and_quoted_values() {
        let d = doc("---\nname: pdf\ndescription: Read PDFs. # a comment\n---\n# PDF\n\nBody\n");
        assert_eq!(d.field("name"), Some("pdf"));
        assert_eq!(d.field("description"), Some("Read PDFs."));
        assert_eq!(d.body, "# PDF\n\nBody\n");

        let d = doc(
            "---\nname: \"x\"\ndescription: \"Use when: a \\\"thing\\\" # not a comment\"\n---\n",
        );
        assert_eq!(d.field("name"), Some("x"));
        assert_eq!(
            d.field("description"),
            Some("Use when: a \"thing\" # not a comment")
        );

        let d = doc("---\ndescription: 'It''s fine: really'\n---\n");
        assert_eq!(d.field("description"), Some("It's fine: really"));
    }

    #[test]
    fn reads_multiline_values() {
        let folded = "---\nname: a\ndescription: >\n  First line\n  continues here.\n\n  New paragraph.\nlicense: MIT\n---\nbody";
        let d = doc(folded);
        assert_eq!(
            d.field("description"),
            Some("First line continues here.\nNew paragraph.")
        );
        assert_eq!(d.field("license"), Some("MIT"));
        assert_eq!(d.body, "body");

        let literal = "---\ndescription: |\n  one\n    two\n---\n";
        assert_eq!(doc(literal).field("description"), Some("one\n  two"));

        let plain = "---\ndescription: Starts here\n  and goes on\n  over lines.\nname: b\n---\n";
        let d = doc(plain);
        assert_eq!(
            d.field("description"),
            Some("Starts here and goes on over lines.")
        );
        assert_eq!(d.field("name"), Some("b"));

        let quoted = "---\ndescription: \"Quoted that\n  wraps\"\n---\n";
        assert_eq!(doc(quoted).field("description"), Some("Quoted that wraps"));

        let next_line = "---\ndescription:\n  Value on the next line\n---\n";
        assert_eq!(
            doc(next_line).field("description"),
            Some("Value on the next line")
        );
    }

    #[test]
    fn skips_nested_values_and_handles_odd_files() {
        let nested = "---\nname: c\nmetadata:\n  author: me\n  tags:\n    - a\nallowed-tools: [Read, Grep]\nlist:\n  - x\n---\n";
        let d = doc(nested);
        assert_eq!(d.field("name"), Some("c"));
        assert_eq!(d.field("metadata"), None);
        assert_eq!(d.field("author"), None);
        assert_eq!(d.field("allowed-tools"), None);
        assert_eq!(d.field("list"), None);

        let crlf = "\u{feff}---\r\nname: d\r\n---\r\nHi\r\n";
        let d = doc(crlf);
        assert_eq!(d.field("name"), Some("d"));
        assert_eq!(d.body, "Hi\n");

        let none = doc("# Just markdown\n");
        assert!(none.fields.is_empty());
        assert_eq!(none.body, "# Just markdown\n");

        assert!(parse("---\nname: e\n").is_err());
    }
}
