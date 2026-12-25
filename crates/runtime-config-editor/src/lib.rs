//! Source-preserving YAML config editing: set/unset/get dotted keys in
//! config.yaml text, changing only the bytes that carry the key.
//! Rust port of src/runtime/runtime_config_editor.cc. libyaml is
//! replaced by a small block-YAML parser that tracks byte marks for
//! every node, which is all the editor's line surgery needs.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

const INDENT_STEP: usize = 2;
const PATH_SEPARATOR: char = '\x1f';
const EMPTY_COLLECTION: &str = "\x1e";
const MAX_NODE_VISITS: usize = 100000;
const MAX_KEY_BYTES: usize = 128;

fn is_key_character(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}

fn split_key(key: &str) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut rest = key;
    loop {
        let segment = match rest.find('.') {
            Some(dot) => &rest[..dot],
            None => rest,
        };
        if segment.is_empty() || !segment.bytes().all(is_key_character) {
            return None;
        }
        path.push(segment.to_string());
        match rest.find('.') {
            None => return Some(path),
            Some(dot) => rest = &rest[dot + 1..],
        }
    }
}

fn break_length(text: &[u8], at: usize) -> usize {
    let byte = |index: usize| -> u8 {
        if index < text.len() {
            text[index]
        } else {
            0
        }
    };
    if byte(at) == b'\r' {
        return if byte(at + 1) == b'\n' { 2 } else { 1 };
    }
    if byte(at) == b'\n' {
        return 1;
    }
    if byte(at) == 0xc2 && byte(at + 1) == 0x85 {
        return 2;
    }
    if byte(at) == 0xe2 && byte(at + 1) == 0x80 && matches!(byte(at + 2), 0xa8 | 0xa9) {
        return 3;
    }
    0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ScalarStyle {
    Plain,
    SingleQuoted,
    DoubleQuoted,
    Literal,
    Folded,
}

#[derive(Clone, Debug)]
enum NodeKind {
    Scalar { value: String, style: ScalarStyle },
    Mapping { flow: bool, pairs: Vec<(usize, usize)> },
    Sequence { flow: bool, items: Vec<usize> },
}

#[derive(Clone, Debug)]
struct Node {
    kind: NodeKind,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug, Default)]
struct LineInfo {
    begin: usize,
    end: usize,
    content: bool,
    key: bool,
    indent: usize,
    name: String,
}

struct Source {
    text: String,
    bytes: Vec<u8>,
    bom: usize,
    eol: String,
    lines: Vec<LineInfo>,
    nodes: Vec<Node>,
    root: Option<usize>,
    open_block_scalar: Option<usize>,
}

fn parse_error(message: &str, line: usize) -> String {
    format!("the file is not valid YAML: {message} on line {}", line + 1)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    lines: &'a [LineInfo],
    pos_line: usize,
    nodes: Vec<Node>,
    anchors: HashMap<String, usize>,
}

impl<'a> Parser<'a> {
    fn line_text(&self, line: usize) -> &'a str {
        let info = &self.lines[line];
        &self.text[info.begin..info.end]
    }

    fn trimmed_line(&self, line: usize) -> &'a str {
        self.line_text(line).trim_start_matches(' ')
    }

    fn indent_of(&self, line: usize) -> usize {
        let text = self.line_text(line);
        text.bytes().take_while(|b| *b == b' ').count()
    }

    fn is_blank_or_comment(&self, line: usize) -> bool {
        let trimmed = self.trimmed_line(line);
        trimmed.is_empty() || trimmed.starts_with('#')
    }

    fn skip_blank_lines(&mut self) {
        while self.pos_line < self.lines.len() && self.is_blank_or_comment(self.pos_line) {
            self.pos_line += 1;
        }
    }

    fn error(&self, message: &str) -> String {
        parse_error(message, self.pos_line.min(self.lines.len().saturating_sub(1)))
    }

    fn add_node(&mut self, kind: NodeKind, start: usize, end: usize) -> usize {
        self.nodes.push(Node { kind, start, end });
        self.nodes.len() - 1
    }

    fn null_node(&mut self, at: usize) -> usize {
        self.add_node(
            NodeKind::Scalar {
                value: String::new(),
                style: ScalarStyle::Plain,
            },
            at,
            at,
        )
    }

    // Parse properties (&anchor / !tag tokens) starting at byte `at` on the
    // current line. Returns (anchor_name, first_value_byte).
    fn parse_properties(&self, mut at: usize, line_end: usize) -> Option<(Option<String>, usize)> {
        let from = at;
        let mut anchor = None;
        let mut saw_property = false;
        loop {
            while at < line_end && self.bytes[at] == b' ' {
                at += 1;
            }
            if at >= line_end || (self.bytes[at] != b'&' && self.bytes[at] != b'!') {
                return Some((anchor, if saw_property { at } else { from }));
            }
            saw_property = true;
            let is_anchor = self.bytes[at] == b'&';
            let start = at + 1;
            let mut end = start;
            while end < line_end && self.bytes[end] != b' ' && break_length(self.bytes, end) == 0 {
                end += 1;
            }
            if is_anchor {
                anchor = Some(self.text[start..end].to_string());
            }
            at = end;
        }
    }
}

impl<'a> Parser<'a> {
    // Folds wrapped lines of a plain/quoted scalar: single breaks become
    // spaces, multiple breaks become that many minus one newlines, and
    // leading/trailing spaces of each line are dropped.
    fn fold_lines(parts: &[&str]) -> String {
        let mut folded = String::new();
        let mut pending_breaks = 0usize;
        let mut first = true;
        for part in parts {
            let trimmed = part.trim_matches(' ');
            if trimmed.is_empty() {
                pending_breaks += 1;
                continue;
            }
            if !first {
                if pending_breaks == 0 {
                    folded.push(' ');
                } else {
                    for _ in 0..pending_breaks.saturating_sub(1) {
                        folded.push('\n');
                    }
                    if pending_breaks == 1 {
                        folded.push(' ');
                    }
                }
            }
            folded.push_str(trimmed);
            first = false;
            pending_breaks = 1;
        }
        folded
    }

    // Parses a quoted scalar starting at byte `at` (the quote). May span
    // lines. Returns (decoded value, byte after closing quote).
    fn parse_quoted(
        &mut self,
        at: usize,
        style: ScalarStyle,
    ) -> Result<(String, usize), String> {
        let quote = self.bytes[at];
        let mut index = at + 1;
        let mut parts: Vec<String> = Vec::new();
        let mut current = String::new();
        while index < self.bytes.len() {
            let byte = self.bytes[index];
            if style == ScalarStyle::SingleQuoted {
                if byte == b'\'' {
                    if self.bytes.get(index + 1) == Some(&b'\'') {
                        current.push('\'');
                        index += 2;
                        continue;
                    }
                    parts.push(current);
                    return Ok((Self::fold_lines_strs(&parts), index + 1));
                }
                if break_length(self.bytes, index) > 0 {
                    parts.push(std::mem::take(&mut current));
                    index += break_length(self.bytes, index);
                    continue;
                }
                // Append one UTF-8 char.
                let ch_len = utf8_len(byte);
                current.push_str(&self.text[index..index + ch_len]);
                index += ch_len;
            } else {
                // Double-quoted.
                if byte == b'"' {
                    parts.push(current);
                    return Ok((Self::fold_lines_strs(&parts), index + 1));
                }
                if byte == b'\\' {
                    let escape = *self.bytes.get(index + 1).unwrap_or(&0);
                    let decoded = match escape {
                        b'0' => Some(("\0".to_string(), 2)),
                        b'a' => Some(("\x07".to_string(), 2)),
                        b'b' => Some(("\x08".to_string(), 2)),
                        b't' | b'\t' => Some(("\t".to_string(), 2)),
                        b'n' => Some(("\n".to_string(), 2)),
                        b'v' => Some(("\x0b".to_string(), 2)),
                        b'f' => Some(("\x0c".to_string(), 2)),
                        b'r' => Some(("\r".to_string(), 2)),
                        b'e' => Some(("\x1b".to_string(), 2)),
                        b' ' => Some((" ".to_string(), 2)),
                        b'"' => Some(("\"".to_string(), 2)),
                        b'/' => Some(("/".to_string(), 2)),
                        b'\\' => Some(("\\".to_string(), 2)),
                        b'N' => Some(("\u{85}".to_string(), 2)),
                        b'_' => Some(("\u{a0}".to_string(), 2)),
                        b'L' => Some(("\u{2028}".to_string(), 2)),
                        b'P' => Some(("\u{2029}".to_string(), 2)),
                        b'x' => {
                            self.read_hex_escape(index + 2, 2)
                                .map(|(c, n)| (c.to_string(), n))
                        }
                        b'u' => {
                            self.read_hex_escape(index + 2, 4)
                                .map(|(c, n)| (c.to_string(), n))
                        }
                        b'U' => {
                            self.read_hex_escape(index + 2, 8)
                                .map(|(c, n)| (c.to_string(), n))
                        }
                        b'\n' | b'\r' => {
                            // Escaped line break: folding handles it as a
                            // break (the backslash-newline is dropped).
                            parts.push(std::mem::take(&mut current));
                            let blen = break_length(self.bytes, index + 1)
                                .max(1);
                            index += 1 + blen;
                            continue;
                        }
                        _ => None,
                    };
                    match decoded {
                        Some((text, consumed)) => {
                            current.push_str(&text);
                            index += consumed;
                        }
                        None => {
                            return Err(self.error("found unknown escape character"));
                        }
                    }
                    continue;
                }
                if break_length(self.bytes, index) > 0 {
                    parts.push(std::mem::take(&mut current));
                    index += break_length(self.bytes, index);
                    continue;
                }
                let ch_len = utf8_len(byte);
                current.push_str(&self.text[index..index + ch_len]);
                index += ch_len;
            }
        }
        Err(self.error("found unexpected end of stream"))
    }

    fn fold_lines_strs(parts: &[String]) -> String {
        let refs: Vec<&str> = parts.iter().map(|s| s.as_str()).collect();
        Self::fold_lines(&refs)
    }

    fn read_hex_escape(&self, at: usize, digits: usize) -> Option<(char, usize)> {
        let slice = self.bytes.get(at..at + digits)?;
        let text = std::str::from_utf8(slice).ok()?;
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(text, 16).ok()?;
        let ch = char::from_u32(value)?;
        // consumed = escape letter + 'x/u/U' + digits, relative to the
        // backslash position index-? : caller passes at=index+2, so
        // total consumed from backslash = 2 + digits.
        Some((ch, 2 + digits))
    }

    // Block scalar (| or >) whose header starts at byte `header` on the
    // current line. Parent indent is the < block indent. Returns
    // (value, end_byte) and advances pos_line past consumed lines.
    fn parse_block_scalar(
        &mut self,
        header: usize,
        parent_indent: usize,
    ) -> Result<(String, usize, ScalarStyle), String> {
        let style = if self.bytes[header] == b'|' {
            ScalarStyle::Literal
        } else {
            ScalarStyle::Folded
        };
        let line_info = self.lines[self.pos_line].clone();
        let mut index = header + 1;
        let mut chomping: Option<u8> = None;
        let mut explicit_indent: Option<usize> = None;
        while index < line_info.end {
            match self.bytes[index] {
                b'+' | b'-' => {
                    chomping = Some(self.bytes[index]);
                    index += 1;
                }
                b'1'..=b'9' => {
                    explicit_indent = Some((self.bytes[index] - b'0') as usize);
                    index += 1;
                }
                b' ' => index += 1,
                b'#' => break,
                _ => return Err(self.error("found unexpected character in block scalar header")),
            }
        }
        // Content lines follow.
        let mut block_indent: Option<usize> = explicit_indent.map(|d| parent_indent + d);
        let mut raw_lines: Vec<String> = Vec::new();
        let mut end_byte = line_info.end;
        self.pos_line += 1;
        while self.pos_line < self.lines.len() {
            let info = self.lines[self.pos_line].clone();
            let text = self.line_text(self.pos_line);
            let blank = text.trim_matches(' ').is_empty();
            if blank {
                raw_lines.push(String::new());
                end_byte = info.end;
                self.pos_line += 1;
                continue;
            }
            let indent = self.indent_of(self.pos_line);
            let required = block_indent.unwrap_or(indent);
            if indent < required {
                break;
            }
            if block_indent.is_none() {
                block_indent = Some(indent);
            }
            let content_start = info.begin + required.min(text.len());
            raw_lines.push(self.text[content_start..info.end].to_string());
            end_byte = info.end;
            self.pos_line += 1;
        }
        // Trailing blank lines are chomping material, not content lines
        // for indent purposes, but they were consumed above; count them
        // back out for value computation per chomping rules.
        let mut trailing_blanks = 0usize;
        while matches!(raw_lines.last(), Some(l) if l.is_empty()) {
            raw_lines.pop();
            trailing_blanks += 1;
        }
        let value = if style == ScalarStyle::Literal {
            let mut v = raw_lines.join("\n");
            if !raw_lines.is_empty() {
                v.push('\n');
            }
            match chomping {
                Some(b'-') => {
                    while v.ends_with('\n') {
                        v.pop();
                    }
                }
                Some(b'+') => {
                    for _ in 0..trailing_blanks {
                        v.push('\n');
                    }
                }
                _ => {}
            }
            v
        } else {
            // Folded: single breaks between non-empty, non-more-indented
            // lines become spaces; blank lines become newlines.
            let mut v = String::new();
            let mut pending_breaks = 0usize;
            for line in &raw_lines {
                if line.is_empty() {
                    pending_breaks += 1;
                    continue;
                }
                if !v.is_empty() {
                    if pending_breaks == 0 {
                        v.push(' ');
                    } else {
                        for _ in 0..pending_breaks {
                            v.push('\n');
                        }
                    }
                }
                v.push_str(line);
                pending_breaks = 1;
            }
            if !raw_lines.is_empty() {
                v.push('\n');
            }
            match chomping {
                Some(b'-') => {
                    while v.ends_with('\n') {
                        v.pop();
                    }
                }
                Some(b'+') => {
                    for _ in 0..trailing_blanks {
                        v.push('\n');
                    }
                }
                _ => {}
            }
            v
        };
        Ok((value, end_byte, style))
    }
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first < 0xe0 {
        2
    } else if first < 0xf0 {
        3
    } else {
        4
    }
}

impl<'a> Parser<'a> {
    fn line_at(&self, byte: usize) -> usize {
        let mut low = 0usize;
        let mut high = self.lines.len();
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            if self.lines[middle].begin <= byte {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }

    fn skip_flow_space(&self, cursor: &mut usize) {
        loop {
            while *cursor < self.bytes.len()
                && (self.bytes[*cursor] == b' ' || self.bytes[*cursor] == b'\t')
            {
                *cursor += 1;
            }
            let blen = break_length(self.bytes, *cursor);
            if blen > 0 {
                *cursor += blen;
                continue;
            }
            if self.bytes.get(*cursor) == Some(&b'#') {
                while *cursor < self.bytes.len() && break_length(self.bytes, *cursor) == 0 {
                    *cursor += 1;
                }
                continue;
            }
            break;
        }
    }

    fn parse_flow_value(&mut self, cursor: &mut usize) -> Result<usize, String> {
        self.skip_flow_space(cursor);
        let start = *cursor;
        let (anchor, after_props) = match self.parse_properties(*cursor, self.bytes.len()) {
            Some(v) => v,
            None => (None, *cursor),
        };
        if after_props != *cursor {
            *cursor = after_props;
            self.skip_flow_space(cursor);
        }
        let node_start = if after_props != start { start } else { *cursor };
        let byte = *self.bytes.get(*cursor).unwrap_or(&0);
        let node = match byte {
            b'{' => self.parse_flow_mapping(cursor)?,
            b'[' => self.parse_flow_sequence(cursor)?,
            b'"' => {
                let (value, end) = self.parse_quoted(*cursor, ScalarStyle::DoubleQuoted)?;
                *cursor = end;
                self.add_node(
                    NodeKind::Scalar {
                        value,
                        style: ScalarStyle::DoubleQuoted,
                    },
                    node_start,
                    end,
                )
            }
            b'\'' => {
                let (value, end) = self.parse_quoted(*cursor, ScalarStyle::SingleQuoted)?;
                *cursor = end;
                self.add_node(
                    NodeKind::Scalar {
                        value,
                        style: ScalarStyle::SingleQuoted,
                    },
                    node_start,
                    end,
                )
            }
            b'*' => {
                let name_start = *cursor + 1;
                let mut end = name_start;
                while end < self.bytes.len()
                    && !matches!(self.bytes[end], b' ' | b',' | b'}' | b']')
                    && break_length(self.bytes, end) == 0
                {
                    end += 1;
                }
                let name = &self.text[name_start..end];
                *cursor = end;
                match self.anchors.get(name).copied() {
                    Some(id) => id,
                    None => {
                        return Err(parse_error("found undefined alias", self.line_at(start)));
                    }
                }
            }
            _ => {
                // Plain flow scalar: segments folded across breaks.
                let mut segments: Vec<String> = Vec::new();
                let mut segment = String::new();
                loop {
                    if *cursor >= self.bytes.len() {
                        break;
                    }
                    let b = self.bytes[*cursor];
                    if matches!(b, b',' | b'}' | b']') {
                        break;
                    }
                    if b == b':'
                        && matches!(
                            self.bytes.get(*cursor + 1),
                            None | Some(b' ') | Some(b',') | Some(b'}') | Some(b']')
                        )
                    {
                        break;
                    }
                    if b == b'#' && segment.ends_with(' ') {
                        break;
                    }
                    let blen = break_length(self.bytes, *cursor);
                    if blen > 0 {
                        segments.push(std::mem::take(&mut segment));
                        *cursor += blen;
                        // Skip leading spaces of the next segment.
                        while self.bytes.get(*cursor) == Some(&b' ') {
                            *cursor += 1;
                        }
                        continue;
                    }
                    let clen = utf8_len(b);
                    segment.push_str(&self.text[*cursor..*cursor + clen]);
                    *cursor += clen;
                }
                if !segment.is_empty() || segments.is_empty() {
                    segments.push(segment);
                }
                let end = *cursor;
                let value = Self::fold_lines_strs(&segments);
                let value = value.trim_matches(' ').to_string();
                self.add_node(
                    NodeKind::Scalar {
                        value,
                        style: ScalarStyle::Plain,
                    },
                    node_start,
                    end,
                )
            }
        };
        if let Some(anchor) = anchor {
            self.anchors.insert(anchor, node);
        }
        Ok(node)
    }

    fn parse_flow_mapping(&mut self, cursor: &mut usize) -> Result<usize, String> {
        let start = *cursor;
        *cursor += 1; // '{'
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        loop {
            self.skip_flow_space(cursor);
            match self.bytes.get(*cursor) {
                Some(b'}') => {
                    *cursor += 1;
                    break;
                }
                None => return Err(parse_error("found unexpected end of stream", self.line_at(start))),
                _ => {}
            }
            let key = self.parse_flow_value(cursor)?;
            self.skip_flow_space(cursor);
            let value = if self.bytes.get(*cursor) == Some(&b':') {
                *cursor += 1;
                self.parse_flow_value(cursor)?
            } else {
                let at = *cursor;
                self.null_node(at)
            };
            pairs.push((key, value));
            self.skip_flow_space(cursor);
            match self.bytes.get(*cursor) {
                Some(b',') => {
                    *cursor += 1;
                }
                Some(b'}') => {
                    *cursor += 1;
                    break;
                }
                _ => {
                    return Err(parse_error(
                        "did not find expected ',' or '}'",
                        self.line_at(*cursor),
                    ))
                }
            }
        }
        let end = *cursor;
        Ok(self.add_node(NodeKind::Mapping { flow: true, pairs }, start, end))
    }

    fn parse_flow_sequence(&mut self, cursor: &mut usize) -> Result<usize, String> {
        let start = *cursor;
        *cursor += 1; // '['
        let mut items: Vec<usize> = Vec::new();
        loop {
            self.skip_flow_space(cursor);
            match self.bytes.get(*cursor) {
                Some(b']') => {
                    *cursor += 1;
                    break;
                }
                None => return Err(parse_error("found unexpected end of stream", self.line_at(start))),
                _ => {}
            }
            let item = self.parse_flow_value(cursor)?;
            items.push(item);
            self.skip_flow_space(cursor);
            match self.bytes.get(*cursor) {
                Some(b',') => {
                    *cursor += 1;
                }
                Some(b']') => {
                    *cursor += 1;
                    break;
                }
                _ => {
                    return Err(parse_error(
                        "did not find expected ',' or ']'",
                        self.line_at(*cursor),
                    ))
                }
            }
        }
        let end = *cursor;
        Ok(self.add_node(NodeKind::Sequence { flow: true, items }, start, end))
    }

    // If the content at (line, byte_col) starts a block mapping entry,
    // returns (key_node_pending, colon_byte, value_byte). Key parsing is
    // tentative: quoted keys are parsed for real only by the caller.
    fn probe_block_key(&self, line: usize, content_byte: usize) -> Option<usize> {
        let info = &self.lines[line];
        let mut index = content_byte;
        if index >= info.end {
            return None;
        }
        let first = self.bytes[index];
        if first == b'"' || first == b'\'' {
            // Find closing quote on this line (single-line probe only).
            let mut i = index + 1;
            while i < info.end {
                let b = self.bytes[i];
                if first == b'"' && b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == first {
                    if first == b'\'' && self.bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    let mut j = i + 1;
                    while j < info.end && self.bytes[j] == b' ' {
                        j += 1;
                    }
                    if j < info.end && self.bytes[j] == b':' {
                        return Some(j);
                    }
                    return None;
                }
                i += 1;
            }
            return None;
        }
        // Plain key: scan to ':' followed by space/EOL, stopping at ' #'.
        while index < info.end {
            let b = self.bytes[index];
            if b == b':' {
                let next = self.bytes.get(index + 1);
                if index + 1 >= info.end || next == Some(&b' ') {
                    return Some(index);
                }
            }
            if b == b'#' && index > content_byte && self.bytes[index - 1] == b' ' {
                return None;
            }
            if matches!(b, b'[' | b']' | b'{' | b'}' | b',') {
                return None;
            }
            index += 1;
        }
        None
    }

    fn parse_block_key(
        &mut self,
        line: usize,
        content_byte: usize,
        colon: usize,
    ) -> Result<usize, String> {
        let first = self.bytes[content_byte];
        if first == b'"' || first == b'\'' {
            let style = if first == b'"' {
                ScalarStyle::DoubleQuoted
            } else {
                ScalarStyle::SingleQuoted
            };
            let (value, _end) = self.parse_quoted(content_byte, style)?;
            return Ok(self.add_node(
                NodeKind::Scalar { value, style },
                content_byte,
                colon,
            ));
        }
        let raw = &self.text[content_byte..colon];
        let value = raw.trim_end_matches(' ').to_string();
        let end = content_byte + value.len();
        Ok(self.add_node(
            NodeKind::Scalar {
                value,
                style: ScalarStyle::Plain,
            },
            content_byte,
            end,
        ))
    }

    // Parses a mapping value whose content starts at `content_byte` on
    // line `line` (after properties). `parent_indent` is the key indent.
    // Returns (node_id, first_unconsumed_line).
    fn parse_block_value(
        &mut self,
        line: usize,
        content_byte: usize,
        parent_indent: usize,
    ) -> Result<(usize, usize), String> {
        let info_end = self.lines[line].end;
        let (anchor, after) = self
            .parse_properties(content_byte, info_end)
            .unwrap_or((None, content_byte));
        let props_start = if after != content_byte {
            Some(content_byte)
        } else {
            None
        };
        let (node, next) = self.parse_block_value_inner(line, after, parent_indent)?;
        if let Some(start) = props_start {
            self.nodes[node].start = start;
        }
        if let Some(name) = anchor {
            self.anchors.insert(name, node);
        }
        Ok((node, next))
    }

    fn parse_block_value_inner(
        &mut self,
        line: usize,
        content_byte: usize,
        parent_indent: usize,
    ) -> Result<(usize, usize), String> {
        let info = self.lines[line].clone();
        let mut at = content_byte;
        while at < info.end && self.bytes[at] == b' ' {
            at += 1;
        }
        if at >= info.end || self.bytes[at] == b'#' {
            // Nested block or null, decided by the following lines.
            let mut probe = line + 1;
            while probe < self.lines.len() && self.is_blank_or_comment(probe) {
                probe += 1;
            }
            if probe >= self.lines.len() {
                self.pos_line = probe;
                let at = self.bytes.len();
                return Ok((self.null_node(at), probe));
            }
            let next_indent = self.indent_of(probe);
            let is_dash = {
                let text = self.trimmed_line(probe);
                text == "-" || text.starts_with("- ")
            };
            if next_indent > parent_indent || (next_indent == parent_indent && is_dash) {
                self.pos_line = probe;
                let node = self.parse_block_node(parent_indent)?;
                return Ok((node, self.pos_line));
            }
            let null_at = at;
            return Ok((self.null_node(null_at), line + 1));
        }
        match self.bytes[at] {
            b'{' | b'[' => {
                let mut cursor = at;
                let node = self.parse_flow_value(&mut cursor)?;
                let end_line = self.line_at(cursor.saturating_sub(1)) + 1;
                Ok((node, end_line))
            }
            b'|' | b'>' => {
                self.pos_line = line;
                let (value, end, style) = self.parse_block_scalar(at, parent_indent)?;
                let node = self.add_node(NodeKind::Scalar { value, style }, at, end);
                Ok((node, self.pos_line))
            }
            b'"' | b'\'' => {
                let style = if self.bytes[at] == b'"' {
                    ScalarStyle::DoubleQuoted
                } else {
                    ScalarStyle::SingleQuoted
                };
                let (value, end) = self.parse_quoted(at, style)?;
                let node = self.add_node(NodeKind::Scalar { value, style }, at, end);
                Ok((node, self.line_at(end.saturating_sub(1)) + 1))
            }
            b'*' => {
                let mut end = at + 1;
                while end < info.end
                    && self.bytes[end] != b' '
                    && break_length(self.bytes, end) == 0
                {
                    end += 1;
                }
                let name = &self.text[at + 1..end];
                match self.anchors.get(name).copied() {
                    Some(id) => Ok((id, line + 1)),
                    None => Err(parse_error("found undefined alias", line)),
                }
            }
            _ => {
                // Plain scalar, possibly multi-line.
                let (value, end_line) = self.parse_plain_scalar(line, at, parent_indent)?;
                let end = {
                    // End byte: last byte of the last consumed content line.
                    let last = end_line.saturating_sub(1);
                    self.lines[last.min(self.lines.len() - 1)].end
                };
                let node = self.add_node(
                    NodeKind::Scalar {
                        value,
                        style: ScalarStyle::Plain,
                    },
                    at,
                    end,
                );
                Ok((node, end_line))
            }
        }
    }

    fn parse_plain_scalar(
        &mut self,
        first_line: usize,
        start_byte: usize,
        parent_indent: usize,
    ) -> Result<(String, usize), String> {
        let mut segments: Vec<String> = Vec::new();
        let mut blanks = 0usize;
        let mut line = first_line;
        let mut at = start_byte;
        loop {
            let info = self.lines[line].clone();
            let text = &self.text[at..info.end];
            let segment = match text.find(" #") {
                Some(hash) => &text[..hash],
                None => text,
            };
            segments.push(segment.trim_matches(' ').to_string());
            // Look ahead over blank lines for a continuation.
            let mut probe = line + 1;
            let mut probe_blanks = 0usize;
            while probe < self.lines.len() && self.line_text(probe).trim_matches(' ').is_empty() {
                probe_blanks += 1;
                probe += 1;
            }
            if probe >= self.lines.len() {
                line = probe;
                break;
            }
            let probe_text = self.line_text(probe);
            if probe_text.trim_start_matches(' ').starts_with('#') {
                line = probe;
                break;
            }
            let indent = self.indent_of(probe);
            if indent <= parent_indent {
                line = probe;
                break;
            }
            for _ in 0..probe_blanks {
                segments.push(String::new());
                blanks += 1;
            }
            let _ = blanks;
            line = probe;
            at = self.lines[line].begin + indent;
        }
        let _ = blanks;
        Ok((Self::fold_lines_strs(&segments), line))
    }

    fn parse_block_node(&mut self, parent_indent: usize) -> Result<usize, String> {
        self.skip_blank_lines();
        if self.pos_line >= self.lines.len() {
            let at = self.bytes.len();
            return Ok(self.null_node(at));
        }
        let line = self.pos_line;
        let indent = self.indent_of(line);
        let content_byte = self.lines[line].begin + indent;
        let trimmed = self.trimmed_line(line);
        if trimmed == "-" || trimmed.starts_with("- ") {
            return self.parse_block_sequence(indent);
        }
        if self.probe_block_key(line, content_byte).is_some() {
            return self.parse_block_mapping(indent, None);
        }
        // Scalar node starting on this line.
        let (node, next_line) = self.parse_block_value(line, content_byte, parent_indent)?;
        self.pos_line = next_line;
        Ok(node)
    }

    fn parse_block_sequence(&mut self, indent: usize) -> Result<usize, String> {
        let start = self.lines[self.pos_line].begin + indent;
        let mut items: Vec<usize> = Vec::new();
        loop {
            self.skip_blank_lines();
            if self.pos_line >= self.lines.len() {
                break;
            }
            let line = self.pos_line;
            if self.indent_of(line) != indent {
                break;
            }
            let trimmed = self.trimmed_line(line);
            if !(trimmed == "-" || trimmed.starts_with("- ")) {
                break;
            }
            let dash_byte = self.lines[line].begin + indent;
            let mut content_byte = dash_byte + 1;
            if content_byte < self.lines[line].end && self.bytes[content_byte] == b' ' {
                content_byte += 1;
            }
            let (item, next_line) = if content_byte >= self.lines[line].end
                || self.bytes[content_byte] == b'#'
                || self.bytes[content_byte] == b' '
                    && self.trimmed_line(line).len() <= 1
            {
                // Nested block on following lines, or null.
                let mut probe = line + 1;
                while probe < self.lines.len() && self.is_blank_or_comment(probe) {
                    probe += 1;
                }
                if probe < self.lines.len() && self.indent_of(probe) > indent {
                    self.pos_line = probe;
                    let node = self.parse_block_node(indent)?;
                    (node, self.pos_line)
                } else {
                    (self.null_node(content_byte), line + 1)
                }
            } else if self.probe_block_key(line, content_byte).is_some() {
                // Mapping starting on the dash line.
                let node = self.parse_block_mapping(indent + 2, Some((line, content_byte)))?;
                (node, self.pos_line)
            } else {
                self.parse_block_value(line, content_byte, indent)?
            };
            items.push(item);
            self.pos_line = next_line;
        }
        let end = items.last().map(|id| self.nodes[*id].end).unwrap_or(start);
        Ok(self.add_node(NodeKind::Sequence { flow: false, items }, start, end))
    }

    fn parse_block_mapping(
        &mut self,
        indent: usize,
        first: Option<(usize, usize)>,
    ) -> Result<usize, String> {
        let start_line = first.map(|(l, _)| l).unwrap_or(self.pos_line);
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let mut pending_first = first;
        loop {
            let (line, content_byte) = match pending_first.take() {
                Some(v) => v,
                None => {
                    self.skip_blank_lines();
                    if self.pos_line >= self.lines.len() {
                        break;
                    }
                    let line = self.pos_line;
                    if self.indent_of(line) != indent {
                        break;
                    }
                    let trimmed = self.trimmed_line(line);
                    if trimmed == "-" || trimmed.starts_with("- ") {
                        break;
                    }
                    (line, self.lines[line].begin + indent)
                }
            };
            let colon = match self.probe_block_key(line, content_byte) {
                Some(c) => c,
                None => break,
            };
            let key = self.parse_block_key(line, content_byte, colon)?;
            let value_line = line;
            let (value, next_line) = self.parse_block_value(value_line, colon + 1, indent)?;
            pairs.push((key, value));
            self.pos_line = next_line;
            let _ = start_line;
        }
        let start = pairs
            .first()
            .map(|(k, _)| self.nodes[*k].start)
            .unwrap_or(self.lines[start_line].begin + indent);
        let end = pairs
            .last()
            .map(|(_, v)| self.nodes[*v].end)
            .unwrap_or(start);
        Ok(self.add_node(NodeKind::Mapping { flow: false, pairs }, start, end))
    }
}

#[derive(Clone, Copy)]
struct Pair {
    mapping: usize,
    key: usize,
    value: usize,
    alias: bool,
    alias_begin: usize,
    alias_end: usize,
}

impl Source {
    fn parse(text: &str) -> Result<Source, String> {
        let bytes = text.as_bytes();
        let byte = |index: usize| -> u8 {
            if index < bytes.len() {
                bytes[index]
            } else {
                0
            }
        };
        if (byte(0) == 0xff && byte(1) == 0xfe) || (byte(0) == 0xfe && byte(1) == 0xff) {
            return Err("the file is not UTF-8".to_string());
        }
        let bom = if byte(0) == 0xef && byte(1) == 0xbb && byte(2) == 0xbf {
            3
        } else {
            0
        };
        let mut eol = "\n".to_string();
        let mut eol_found = false;
        let mut lines: Vec<LineInfo> = Vec::new();
        let mut line = LineInfo::default();
        let mut at = 0usize;
        while at < bytes.len() {
            let length = break_length(bytes, at);
            if length == 0 {
                at += 1;
                continue;
            }
            if !eol_found {
                eol_found = true;
                eol = String::from_utf8_lossy(&bytes[at..at + length]).to_string();
            }
            line.end = at;
            lines.push(line);
            at += length;
            line = LineInfo {
                begin: at,
                ..Default::default()
            };
        }
        line.end = bytes.len();
        lines.push(line);

        let (mut parser_nodes, root) = {
            let mut parser = Parser {
                text,
                bytes,
                lines: &lines,
                pos_line: 0,
                nodes: Vec::new(),
                anchors: HashMap::new(),
            };
            parser.skip_blank_lines();
            let mut root: Option<usize> = None;
            if parser.pos_line < lines.len() {
                let first = parser.pos_line;
                let trimmed = parser.trimmed_line(first);
                if trimmed == "..." {
                    // Empty document ended immediately.
                } else if trimmed == "---" || trimmed.starts_with("--- ") {
                    let after_marker = parser.lines[first].begin
                        + parser.indent_of(first)
                        + 3;
                    let rest = &text[after_marker..lines[first].end];
                    if rest.trim_matches(' ').is_empty()
                        || rest.trim_start_matches(' ').starts_with('#')
                    {
                        parser.pos_line = first + 1;
                        parser.skip_blank_lines();
                        if parser.pos_line < lines.len()
                            && parser.trimmed_line(parser.pos_line) != "..."
                        {
                            root = Some(parser.parse_block_node(0)?);
                        }
                    } else {
                        // Content on the marker line itself.
                        let content_byte = after_marker
                            + (rest.bytes().take_while(|b| *b == b' ').count());
                        let node = parser.parse_block_value(first, content_byte, 0)?;
                        parser.pos_line = node.1;
                        root = Some(node.0);
                    }
                } else {
                    root = Some(parser.parse_block_node(0)?);
                }
            }
            if root.is_none() {
                // Empty document: a null scalar root, as libyaml reports.
                let id = parser.add_node(
                    NodeKind::Scalar {
                        value: String::new(),
                        style: ScalarStyle::Plain,
                    },
                    0,
                    0,
                );
                root = Some(id);
            }
            // Trailing content after the first document is an error, as the
            // single-document libyaml load would leave it unread.
            {
                let mut probe = parser.pos_line;
                while probe < lines.len() {
                    let trimmed = parser.trimmed_line(probe);
                    if trimmed == "..." {
                        break;
                    }
                    if !parser.is_blank_or_comment(probe) {
                        return Err(parse_error(
                            "did not find expected <document start>",
                            probe,
                        ));
                    }
                    probe += 1;
                }
            }
            (parser.nodes, root)
        };
        let mut source = Source {
            text: text.to_string(),
            bytes: bytes.to_vec(),
            bom,
            eol,
            lines,
            nodes: parser_nodes,
            root,
            open_block_scalar: None,
        };
        if let Some(root_id) = source.root {
            source.check(root_id)?;
            source.index_node(root_id);
        }
        Ok(source)
    }

    fn line_at(&self, byte: usize) -> usize {
        let mut low = 0usize;
        let mut high = self.lines.len();
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            if self.lines[middle].begin <= byte {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }

    fn column_byte(&self, line: usize, column: usize) -> usize {
        self.lines[line].begin + if line == 0 { self.bom } else { 0 } + column
    }

    fn column_of(&self, byte: usize) -> usize {
        // Character column of a byte, BOM excluded on line 0.
        let line = self.line_at(byte);
        let start = self.lines[line].begin + if line == 0 { self.bom } else { 0 };
        if byte <= start {
            0
        } else {
            self.text[start..byte].chars().count()
        }
    }

    fn check(&self, root: usize) -> Result<(), String> {
        let mut open: Vec<bool> = vec![false; self.nodes.len()];
        let mut visits = 0usize;
        self.check_node(root, &mut open, &mut visits)
    }

    fn check_node(
        &self,
        node: usize,
        open: &mut [bool],
        visits: &mut usize,
    ) -> Result<(), String> {
        *visits += 1;
        if *visits > MAX_NODE_VISITS {
            return Err("the file's aliases repeat too much of it".to_string());
        }
        match &self.nodes[node].kind {
            NodeKind::Scalar { .. } => Ok(()),
            NodeKind::Mapping { pairs, .. } => {
                if open[node] {
                    return Err(
                        "an alias in the file names the section it is in".to_string()
                    );
                }
                open[node] = true;
                let mut names: BTreeSet<String> = BTreeSet::new();
                for (key, value) in pairs {
                    if let NodeKind::Scalar { value: key_value, .. } =
                        &self.nodes[*key].kind
                    {
                        if !names.insert(key_value.clone()) {
                            return Err(format!(
                                "the key {key_value} is set twice, again on line {}",
                                self.line_at(self.nodes[*key].start) + 1
                            ));
                        }
                    }
                    self.check_node(*value, open, visits)?;
                }
                open[node] = false;
                Ok(())
            }
            NodeKind::Sequence { items, .. } => {
                if open[node] {
                    return Err(
                        "an alias in the file names the section it is in".to_string()
                    );
                }
                open[node] = true;
                for item in items {
                    self.check_node(*item, open, visits)?;
                }
                open[node] = false;
                Ok(())
            }
        }
    }

    fn is_null(&self, node: usize) -> bool {
        matches!(&self.nodes[node].kind, NodeKind::Scalar{..})
            && self.nodes[node].start == self.nodes[node].end
    }

    fn is_block_collection(&self, node: usize) -> bool {
        match &self.nodes[node].kind {
            NodeKind::Mapping { flow, .. } => !flow,
            NodeKind::Sequence { flow, .. } => !flow,
            NodeKind::Scalar { .. } => false,
        }
    }

    fn is_flow_mapping(&self, node: usize) -> bool {
        matches!(&self.nodes[node].kind, NodeKind::Mapping { flow: true, .. })
    }

    fn scalar_value(&self, node: usize) -> Option<&str> {
        match &self.nodes[node].kind {
            NodeKind::Scalar { value, .. } => Some(value),
            _ => None,
        }
    }

    fn last_byte(&self, node: usize) -> usize {
        match &self.nodes[node].kind {
            NodeKind::Scalar { style, .. } => {
                let begin = self.nodes[node].start;
                let mut end = self.nodes[node].end;
                if matches!(style, ScalarStyle::Literal | ScalarStyle::Folded) {
                    while end > begin + 1 {
                        let line = self.line_at(end - 1);
                        if end > self.lines[line].end {
                            end = self.lines[line].end;
                        } else if self.bytes[end - 1] == b' ' {
                            end -= 1;
                        } else {
                            break;
                        }
                    }
                }
                end
            }
            NodeKind::Mapping { flow, pairs } => {
                if *flow || pairs.is_empty() {
                    self.nodes[node].end
                } else {
                    let (key, value) = pairs[pairs.len() - 1];
                    self.nodes[key]
                        .end
                        .max(self.last_byte(value))
                }
            }
            NodeKind::Sequence { flow, items } => {
                if *flow || items.is_empty() {
                    self.nodes[node].end
                } else {
                    self.last_byte(*items.last().unwrap())
                }
            }
        }
    }

    fn after_colon(&self, pair: &Pair, has_colon: Option<&mut bool>) -> usize {
        let at = self.nodes[pair.key].end;
        let mut colon = at;
        while colon < self.bytes.len() && self.bytes[colon] == b' ' {
            colon += 1;
        }
        let found = colon < self.bytes.len() && self.bytes[colon] == b':';
        if let Some(out) = has_colon {
            *out = found;
        }
        if found {
            colon + 1
        } else {
            at
        }
    }

    fn properties_end(&self, from: usize) -> usize {
        let mut end = from;
        loop {
            let mut at = end;
            while at < self.bytes.len() && self.bytes[at] == b' ' {
                at += 1;
            }
            if at >= self.bytes.len() || (self.bytes[at] != b'&' && self.bytes[at] != b'!') {
                return end;
            }
            end = at;
            while end < self.bytes.len()
                && self.bytes[end] != b' '
                && break_length(&self.bytes, end) == 0
            {
                end += 1;
            }
        }
    }

    fn make_pair(&self, mapping: usize, key: usize, value: usize) -> Pair {
        let mut pair = Pair {
            mapping,
            key,
            value,
            alias: false,
            alias_begin: 0,
            alias_end: 0,
        };
        let mut has_colon = false;
        let after = self.after_colon(&pair, Some(&mut has_colon));
        let mut star = after;
        while star < self.bytes.len() && self.bytes[star] == b' ' {
            star += 1;
        }
        if has_colon && star < self.bytes.len() && self.bytes[star] == b'*' {
            let flow = self.is_flow_mapping(mapping);
            let mut end = star + 1;
            while end < self.bytes.len()
                && self.bytes[end] != b' '
                && break_length(&self.bytes, end) == 0
                && !(flow && matches!(self.bytes[end], b',' | b'}'))
            {
                end += 1;
            }
            pair.alias = true;
            pair.alias_begin = star;
            pair.alias_end = end;
        }
        pair
    }

    fn find_pair(&self, mapping: Option<usize>, name: &str) -> Option<Pair> {
        let mapping = mapping?;
        let NodeKind::Mapping { pairs, .. } = &self.nodes[mapping].kind else {
            return None;
        };
        for (key, value) in pairs {
            if self.scalar_value(*key) == Some(name) {
                return Some(self.make_pair(mapping, *key, *value));
            }
        }
        None
    }

    fn pair_count(&self, mapping: usize) -> usize {
        match &self.nodes[mapping].kind {
            NodeKind::Mapping { pairs, .. } => pairs.len(),
            _ => 0,
        }
    }

    fn value_end(&self, pair: &Pair) -> usize {
        if pair.alias {
            pair.alias_end
        } else {
            self.last_byte(pair.value).max(self.after_colon(pair, None))
        }
    }

    fn flatten_into(
        &self,
        node: usize,
        prefix: &str,
        leaves: &mut BTreeMap<String, String>,
    ) {
        match &self.nodes[node].kind {
            NodeKind::Scalar { value, .. } => {
                leaves.insert(prefix.to_string(), value.clone());
            }
            NodeKind::Mapping { pairs, .. } => {
                if pairs.is_empty() {
                    leaves.insert(prefix.to_string(), EMPTY_COLLECTION.to_string());
                    return;
                }
                for (key, value) in pairs {
                    let name = self
                        .scalar_value(*key)
                        .unwrap_or("?")
                        .to_string();
                    let child_prefix = if prefix.is_empty() {
                        name
                    } else {
                        format!("{prefix}{PATH_SEPARATOR}{name}")
                    };
                    self.flatten_into(*value, &child_prefix, leaves);
                }
            }
            NodeKind::Sequence { items, .. } => {
                if items.is_empty() {
                    leaves.insert(prefix.to_string(), EMPTY_COLLECTION.to_string());
                    return;
                }
                for (index, item) in items.iter().enumerate() {
                    let child_prefix = format!("{prefix}{PATH_SEPARATOR}{index}");
                    self.flatten_into(*item, &child_prefix, leaves);
                }
            }
        }
    }

    fn flatten(&self, root: usize) -> BTreeMap<String, String> {
        let mut leaves = BTreeMap::new();
        self.flatten_into(root, "", &mut leaves);
        leaves
    }

    fn index_node(&mut self, node: usize) {
        let start = self.nodes[node].start;
        let first = self.line_at(start);
        let last_byte = self.last_byte(node);
        let last = self.line_at(last_byte.saturating_sub(1));
        if !self.is_block_collection(node) {
            for line in (first + 1)..=last.min(self.lines.len().saturating_sub(1)) {
                self.lines[line].content = true;
            }
            if let NodeKind::Scalar { style, .. } = &self.nodes[node].kind {
                if last > first
                    && last_byte == self.bytes.len()
                    && matches!(style, ScalarStyle::Literal | ScalarStyle::Folded)
                {
                    self.open_block_scalar = Some(node);
                }
            }
            return;
        }
        match &self.nodes[node].kind {
            NodeKind::Sequence { items, .. } => {
                let items = items.clone();
                for item in items {
                    self.index_node(item);
                }
            }
            NodeKind::Mapping { pairs, .. } => {
                let pairs = pairs.clone();
                for (key, value) in pairs {
                    let key_byte = self.nodes[key].start;
                    let key_line = self.line_at(key_byte);
                    if self.scalar_value(key).is_some()
                        && self.column_byte(key_line, self.column_of(key_byte)) == key_byte
                    {
                        let prefix = &self.text[self.lines[key_line].begin..key_byte];
                        if prefix.trim_matches(|c| c == ' ' || c == '\u{feff}').is_empty() {
                            self.lines[key_line].key = true;
                            self.lines[key_line].indent = self.column_of(key_byte);
                            self.lines[key_line].name =
                                self.scalar_value(key).unwrap_or("").to_string();
                        }
                    }
                    self.index_node(value);
                }
            }
            NodeKind::Scalar { .. } => {}
        }
    }
}

// ------------------------------------------------------------------ edits --

#[derive(Clone, Debug)]
struct Edit {
    begin: usize,
    end: usize,
    text: String,
}

struct CommentedKey {
    indent: usize,
    name: String,
    rest: String,
}

fn parse_commented_key(line: &str) -> Option<CommentedKey> {
    let bytes = line.as_bytes();
    let hash = bytes.iter().position(|b| *b != b' ')?;
    if bytes[hash] != b'#' {
        return None;
    }
    let mut name_at = hash + 1;
    while name_at < bytes.len() && bytes[name_at] == b' ' {
        name_at += 1;
    }
    if name_at >= bytes.len() || name_at == hash + 1 {
        return None;
    }
    let mut end = name_at;
    while end < bytes.len() && is_key_character(bytes[end]) {
        end += 1;
    }
    if end == name_at || end >= bytes.len() || bytes[end] != b':' {
        return None;
    }
    if end + 1 < bytes.len() && bytes[end + 1] != b' ' {
        return None;
    }
    Some(CommentedKey {
        indent: name_at - 2,
        name: line[name_at..end].to_string(),
        rest: line[end + 1..].to_string(),
    })
}

fn trailing_comment(rest: &str) -> &str {
    let bytes = rest.as_bytes();
    let mut quote: u8 = 0;
    let mut index = 0usize;
    while index < bytes.len() {
        let c = bytes[index];
        if quote != 0 {
            if c == b'\\' && quote == b'"' {
                index += 1;
            } else if c == quote {
                quote = 0;
            }
            index += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'#' && index > 0 && bytes[index - 1] == b' ' {
            let mut start = index;
            while start > 0 && bytes[start - 1] == b' ' {
                start -= 1;
            }
            let value = bytes.iter().position(|b| *b != b' ').unwrap_or(index);
            return &rest[if value < start { start } else { index - 1 }..];
        }
        index += 1;
    }
    ""
}

fn append_hex_escape(byte: u8, scalar: &mut String) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    scalar.push_str("\\x");
    scalar.push(DIGITS[(byte >> 4) as usize] as char);
    scalar.push(DIGITS[(byte & 0xf) as usize] as char);
}

// The YAML text of a string value: plain when that reads back unchanged,
// otherwise double quoted with escapes.
fn quote_string(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut plain = !value.is_empty()
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.starts_with('-');
    for &c in bytes {
        if !(is_key_character(c) || c == b'.' || c == b'/' || c == b' ') {
            plain = false;
        }
    }
    if plain {
        return value.to_string();
    }
    let byte = |index: usize| -> u8 {
        if index < bytes.len() {
            bytes[index]
        } else {
            0
        }
    };
    let mut scalar = String::from("\"");
    let mut index = 0usize;
    while index < bytes.len() {
        let c = bytes[index];
        if c == b'"' || c == b'\\' {
            scalar.push('\\');
            scalar.push(c as char);
        } else if c < 0x20 || c == 0x7f {
            append_hex_escape(c, &mut scalar);
        } else if c == 0xc2 && (0x80..=0x9f).contains(&byte(index + 1)) {
            append_hex_escape(byte(index + 1), &mut scalar);
            index += 1;
        } else if c == 0xe2
            && byte(index + 1) == 0x80
            && matches!(byte(index + 2), 0xa8 | 0xa9)
        {
            scalar.push_str(if byte(index + 2) == 0xa8 { "\\L" } else { "\\P" });
            index += 2;
        } else if c == 0xef && byte(index + 1) == 0xbb && byte(index + 2) == 0xbf {
            scalar.push_str("\\uFEFF");
            index += 2;
        } else {
            scalar.push(c as char);
        }
        index += 1;
    }
    scalar.push('"');
    scalar
}

fn key_text(indent: usize, name: &str) -> String {
    let mut text = " ".repeat(indent);
    text.push_str(name);
    text.push(':');
    text
}

fn first_text(source: &Source, line: usize) -> usize {
    let info = &source.lines[line];
    let from = source.column_byte(line, 0);
    let mut at = from;
    while at < source.bytes.len() && source.bytes[at] == b' ' {
        at += 1;
    }
    if at >= source.bytes.len() || at > info.end {
        info.end
    } else {
        at
    }
}

// Comments out every line of text in [first, last], putting the "#" at
// `column` or at the line's own indentation when that is shallower.
fn comment_out(source: &Source, first: usize, last: usize, column: usize, edits: &mut Vec<Edit>) {
    if last >= source.lines.len() {
        return;
    }
    for line in first..=last {
        let info = &source.lines[line];
        let text = first_text(source, line);
        if text == info.end || (source.bytes[text] == b'#' && !info.content) {
            continue;
        }
        let at = source.column_byte(line, column).min(text);
        edits.push(Edit {
            begin: at,
            end: at,
            text: "# ".to_string(),
        });
    }
}

// Last line of the section that ends at `anchor`, counting the comments
// below it that are indented to at least `min_column`.
fn extend_over_comments(source: &Source, mut anchor: usize, min_column: usize) -> usize {
    let mut line = anchor + 1;
    while line < source.lines.len() {
        let info = &source.lines[line];
        let text = first_text(source, line);
        if text == info.end {
            line += 1;
            continue;
        }
        if info.key || info.content || source.bytes[text] != b'#' {
            break;
        }
        if text - source.column_byte(line, 0) >= min_column {
            anchor = line;
        }
        line += 1;
    }
    anchor
}

fn insert_lines_after(source: &Source, line: usize, added: &[String], edits: &mut Vec<Edit>) {
    let mut edit = Edit {
        begin: 0,
        end: 0,
        text: String::new(),
    };
    if line + 1 < source.lines.len() {
        edit.begin = source.lines[line + 1].begin;
        edit.end = edit.begin;
        for text in added {
            edit.text.push_str(text);
            edit.text.push_str(&source.eol);
        }
    } else {
        edit.begin = source.bytes.len();
        edit.end = edit.begin;
        for text in added {
            edit.text.push_str(&source.eol);
            edit.text.push_str(text);
        }
        edit.text.push_str(&source.eol);
        if let Some(scalar) = source.open_block_scalar {
            // The line break this adds would become part of the scalar.
            // Stripping its final breaks keeps the value it has now.
            let header = source.nodes[scalar].start;
            let header_line = source.line_at(header);
            let header_end = source.lines[header_line].end;
            let slice = &source.text[header..header_end];
            let truncated_end = slice
                .find(|c| c == ' ' || c == '#')
                .unwrap_or(slice.len());
            let indicators = &slice[..truncated_end];
            if let Some(keep) = indicators.find('+') {
                edits.push(Edit {
                    begin: header + keep,
                    end: header + keep + 1,
                    text: "-".to_string(),
                });
            } else if !indicators.contains('-') {
                edits.push(Edit {
                    begin: header + 1,
                    end: header + 1,
                    text: "-".to_string(),
                });
            }
        }
    }
    edits.push(edit);
}

fn append_lines(source: &Source, added: &[String], edits: &mut Vec<Edit>) {
    let last = source.lines.len() - 1;
    if source.lines[last].begin != source.lines[last].end {
        insert_lines_after(source, last, added, edits);
        return;
    }
    let mut edit = Edit {
        begin: source.bytes.len(),
        end: source.bytes.len(),
        text: String::new(),
    };
    for text in added {
        edit.text.push_str(text);
        edit.text.push_str(&source.eol);
    }
    edits.push(edit);
}

fn apply_edits(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|edit| edit.begin);
    let mut result = String::new();
    let mut at = 0usize;
    for edit in edits {
        if edit.begin < at {
            continue;
        }
        result.push_str(&text[at..edit.begin]);
        result.push_str(&edit.text);
        at = at.max(edit.end);
    }
    result.push_str(&text[at..]);
    result
}

#[derive(Clone, Debug)]
struct StackEntry {
    indent: usize,
    name: String,
    line: usize,
}

fn pop_to_parent_of(indent: usize, entries: &mut Vec<StackEntry>) {
    while entries.last().map(|e| e.indent >= indent).unwrap_or(false) {
        entries.pop();
    }
}

fn on_path(entries: &[StackEntry], name: &str, path: &[String]) -> bool {
    if entries.len() >= path.len() || path[entries.len()] != name {
        return false;
    }
    entries
        .iter()
        .enumerate()
        .all(|(index, entry)| entry.name == path[index])
}

// Lines of the commented-out keys that lead from the section holding the
// first `depth` names of `path` down to `path` itself, or empty.
fn find_commented_chain(
    source: &Source,
    path: &[String],
    depth: usize,
    column: usize,
) -> Vec<usize> {
    let mut active: Vec<StackEntry> = Vec::new();
    let mut overlay: Vec<StackEntry> = Vec::new();
    let mut overlay_base = 0usize;
    let mut off_path = false;
    let mut off_path_indent = 0usize;
    for index in 0..source.lines.len() {
        let info = &source.lines[index];
        if info.key {
            off_path = false;
            overlay.clear();
            pop_to_parent_of(info.indent, &mut active);
            active.push(StackEntry {
                indent: info.indent,
                name: info.name.clone(),
                line: index,
            });
            continue;
        }
        if info.content {
            continue;
        }
        let begin = source.column_byte(index, 0);
        if begin > info.end {
            continue;
        }
        let Some(parsed) = parse_commented_key(&source.text[begin..info.end]) else {
            continue;
        };
        if off_path && parsed.indent > off_path_indent {
            continue;
        }
        off_path = false;
        let mut chain = active.clone();
        if !overlay.is_empty() {
            chain.truncate(overlay_base);
            chain.extend(overlay.iter().cloned());
        }
        pop_to_parent_of(parsed.indent, &mut chain);
        if !on_path(&chain, &parsed.name, path) {
            pop_to_parent_of(parsed.indent, &mut overlay);
            off_path = true;
            off_path_indent = parsed.indent;
            continue;
        }
        if overlay.is_empty() || chain.len() < overlay_base {
            overlay_base = chain.len();
        }
        overlay = chain[overlay_base..].to_vec();
        overlay.push(StackEntry {
            indent: parsed.indent,
            name: parsed.name.clone(),
            line: index,
        });
        if chain.len() + 1 != path.len() || overlay_base != depth {
            continue;
        }
        let mut cuts_a_section = false;
        for next in (index + 1)..source.lines.len() {
            let following = &source.lines[next];
            let text = first_text(source, next);
            if text == following.end
                || (source.bytes[text] == b'#' && !following.content)
            {
                continue;
            }
            cuts_a_section = following.content
                || text - source.column_byte(next, 0) > column;
            break;
        }
        if !cuts_a_section {
            return overlay.iter().map(|entry| entry.line).collect();
        }
    }
    Vec::new()
}

// "a: {b: {c: value}}" for the names of `path` from `depth` on.
fn flow_text(path: &[String], depth: usize, scalar: &str) -> String {
    let mut text = String::new();
    for index in depth..path.len() {
        text.push_str(&path[index]);
        text.push_str(": ");
        if index + 1 < path.len() {
            text.push('{');
        }
    }
    text.push_str(scalar);
    for _ in 0..path.len().saturating_sub(depth + 1) {
        text.push('}');
    }
    text
}

fn join_path(path: &[String], count: usize) -> String {
    path[..count].join(&PATH_SEPARATOR.to_string())
}

fn erase_subtree(prefix: &str, leaves: &mut BTreeMap<String, String>) {
    leaves.remove(prefix);
    let children = format!("{prefix}{PATH_SEPARATOR}");
    let doomed: Vec<String> = leaves
        .keys()
        .filter(|key| key.starts_with(&children))
        .cloned()
        .collect();
    for key in doomed {
        leaves.remove(&key);
    }
}

fn fail(key: &str, reason: &str) -> EditOutcome {
    EditOutcome {
        text: String::new(),
        error: format!("cannot change {key}: {reason}"),
    }
}

fn fill_empty_value(source: &Source, pair: &Pair, text: &str, edits: &mut Vec<Edit>) {
    let mut has_colon = false;
    let at = source.after_colon(pair, Some(&mut has_colon));
    edits.push(Edit {
        begin: at,
        end: at,
        text: format!("{}{text}", if has_colon { " " } else { ": " }),
    });
}

fn comment_out_block_value(source: &Source, pair: &Pair, edits: &mut Vec<Edit>) {
    let key_line = source.line_at(source.nodes[pair.key].start);
    let first = source
        .line_at(source.nodes[pair.value].start)
        .max(key_line + 1);
    let last = source.line_at(source.last_byte(pair.value).saturating_sub(1));
    comment_out(source, first, last, source.column_of(source.nodes[pair.key].start), edits);
}

// Last line a block section owns. A block value that keeps its final
// line breaks ("|+") owns the blank lines after it.
fn last_line(source: &Source, node: usize) -> usize {
    let mut line = source.line_at(source.last_byte(node).saturating_sub(1));
    let mut leaf = node;
    loop {
        match &source.nodes[leaf].kind {
            NodeKind::Mapping { pairs, .. } => {
                if pairs.is_empty() {
                    return line;
                }
                leaf = pairs[pairs.len() - 1].1;
            }
            NodeKind::Sequence { items, .. } => {
                if items.is_empty() {
                    return line;
                }
                leaf = *items.last().unwrap();
            }
            NodeKind::Scalar { .. } => break,
        }
    }
    let is_block_scalar = matches!(
        &source.nodes[leaf].kind,
        NodeKind::Scalar { style: ScalarStyle::Literal | ScalarStyle::Folded, .. }
    );
    if !is_block_scalar || source.line_at(source.last_byte(leaf).saturating_sub(1)) != line {
        return line;
    }
    let header = source.nodes[leaf].start;
    let header_line = source.line_at(header);
    let slice = &source.text[header..source.lines[header_line].end];
    let truncated_end = slice.find(|c| c == ' ' || c == '#').unwrap_or(slice.len());
    if !slice[..truncated_end].contains('+') {
        return line;
    }
    // The last entry of lines() is the text after the final line break,
    // which the value does not own.
    while line + 2 < source.lines.len()
        && first_text(source, line + 1) == source.lines[line + 1].end
    {
        line += 1;
    }
    line
}

fn set_existing(source: &Source, pair: &Pair, scalar: &str, edits: &mut Vec<Edit>) {
    let value = pair.value;
    if pair.alias {
        edits.push(Edit {
            begin: pair.alias_begin,
            end: pair.alias_end,
            text: scalar.to_string(),
        });
    } else if source.is_null(value) {
        fill_empty_value(source, pair, scalar, edits);
    } else if source.is_block_collection(value) {
        // A section becomes a single value: its lines stay as comments.
        comment_out_block_value(source, pair, edits);
        let at = source.properties_end(source.after_colon(pair, None));
        edits.push(Edit {
            begin: at,
            end: at,
            text: format!(" {scalar}"),
        });
    } else {
        // An anchor or tag in front of the value stays.
        let begin = source.nodes[value].start;
        let end = source.last_byte(value);
        let properties = source.properties_end(begin);
        let content = {
            let mut at = properties;
            while at < source.bytes.len()
                && matches!(source.bytes[at], b' ' | b'\r' | b'\n')
            {
                at += 1;
            }
            if at >= source.bytes.len() {
                None
            } else {
                Some(at)
            }
        };
        if properties == begin {
            edits.push(Edit {
                begin,
                end,
                text: scalar.to_string(),
            });
        } else if content.is_none() || content.unwrap() >= end {
            edits.push(Edit {
                begin: properties,
                end: properties,
                text: format!(" {scalar}"),
            });
        } else {
            edits.push(Edit {
                begin: content.unwrap(),
                end,
                text: scalar.to_string(),
            });
        }
    }
}

// Adds a key that the file does not have. `chain` holds the sections of
// `path` that do exist. Returns whether the innermost one held a value
// that had to make way for a section.
fn set_missing(
    source: &Source,
    root: Option<usize>,
    chain: &[Pair],
    path: &[String],
    scalar: &str,
    edits: &mut Vec<Edit>,
) -> bool {
    let depth = chain.len();
    let container: Option<usize> = if depth > 0 {
        Some(chain[depth - 1].value)
    } else {
        root
    };
    let is_mapping = container
        .map(|c| matches!(source.nodes[c].kind, NodeKind::Mapping { .. }))
        .unwrap_or(false);

    if depth > 0 && !is_mapping && source.is_flow_mapping(chain[depth - 1].mapping) {
        let text = format!("{{{}}}", flow_text(path, depth, scalar));
        let parent = &chain[depth - 1];
        if source.is_null(parent.value) {
            fill_empty_value(source, parent, &text, edits);
        } else {
            edits.push(Edit {
                begin: source.nodes[parent.value].start,
                end: source.last_byte(parent.value),
                text,
            });
        }
        return true;
    }
    if is_mapping && container.map(|c| source.is_flow_mapping(c)).unwrap_or(false) {
        let container = container.unwrap();
        let NodeKind::Mapping { pairs, .. } = &source.nodes[container].kind else {
            unreachable!()
        };
        if pairs.is_empty() {
            let at = source.text[source.nodes[container].start..]
                .find('{')
                .map(|p| source.nodes[container].start + p + 1)
                .unwrap_or(source.nodes[container].start);
            edits.push(Edit {
                begin: at,
                end: at,
                text: flow_text(path, depth, scalar),
            });
        } else {
            let (last_key, last_value) = pairs[pairs.len() - 1];
            let last_pair = source.make_pair(container, last_key, last_value);
            let at = source.value_end(&last_pair);
            edits.push(Edit {
                begin: at,
                end: at,
                text: format!(", {}", flow_text(path, depth, scalar)),
            });
        }
        return false;
    }

    let mut indent = 0usize;
    let mut anchor = 0usize;
    if depth > 0 && !is_mapping {
        let parent = &chain[depth - 1];
        let column = source.column_of(source.nodes[parent.key].start);
        let after = source.after_colon(parent, None);
        let container_node = parent.value;
        if source.is_block_collection(container_node) {
            comment_out_block_value(source, parent, edits);
        } else if !source.is_null(container_node) {
            edits.push(Edit {
                begin: after,
                end: source.last_byte(container_node),
                text: String::new(),
            });
        }
        indent = column + INDENT_STEP;
        let anchor_byte = source.last_byte(container_node).max(after);
        anchor = extend_over_comments(
            source,
            source.line_at(anchor_byte.saturating_sub(1)),
            column + 1,
        );
    } else if let Some(container) = container {
        if let NodeKind::Mapping { pairs, .. } = &source.nodes[container].kind {
            if let Some((first_key, _)) = pairs.first() {
                indent = source.column_of(source.nodes[*first_key].start);
            }
        }
        anchor = extend_over_comments(
            source,
            last_line(source, container),
            if depth > 0 {
                source.column_of(source.nodes[chain[depth - 1].key].start) + 1
            } else {
                0
            },
        );
    }

    let commented = find_commented_chain(source, path, depth, indent);
    if !commented.is_empty() {
        // The first key takes the column its section's keys use, which
        // need not be the column it was commented out at. The rest keep
        // their offset.
        let mut first_indent = 0usize;
        for line in &commented {
            let info = &source.lines[*line];
            let begin = source.column_byte(*line, 0);
            let parsed = parse_commented_key(&source.text[begin..info.end])
                .expect("commented chain lines parse as commented keys");
            if *line == commented[0] {
                first_indent = parsed.indent;
            }
            let mut text = key_text(
                indent + parsed.indent.saturating_sub(first_indent),
                &parsed.name,
            );
            // A commented key on the way down becomes a section, so only
            // the last one keeps a value.
            if *line == *commented.last().unwrap() {
                text.push(' ');
                text.push_str(scalar);
            }
            text.push_str(trailing_comment(&parsed.rest));
            edits.push(Edit {
                begin,
                end: info.end,
                text,
            });
        }
    } else {
        let mut added: Vec<String> = Vec::new();
        let mut current_indent = indent;
        for index in depth..path.len() {
            added.push(key_text(current_indent, &path[index]));
            current_indent += INDENT_STEP;
        }
        let last_index = added.len() - 1;
        added[last_index].push(' ');
        added[last_index].push_str(scalar);
        if container.is_none() {
            append_lines(source, &added, edits);
        } else {
            insert_lines_after(source, anchor, &added, edits);
        }
    }
    depth > 0 && !is_mapping
}

fn unset_value(source: &Source, chain: &[Pair], edits: &mut Vec<Edit>) {
    let pair = &chain[chain.len() - 1];
    let key_begin = source.nodes[pair.key].start;
    let value_end = source.value_end(pair);
    if source.is_flow_mapping(pair.mapping) {
        let NodeKind::Mapping { pairs, .. } = &source.nodes[pair.mapping].kind else {
            unreachable!()
        };
        let raw_index = pairs.iter().position(|(k, _)| *k == pair.key).unwrap();
        if raw_index + 1 < pairs.len() {
            edits.push(Edit {
                begin: key_begin,
                end: source.nodes[pairs[raw_index + 1].0].start,
                text: String::new(),
            });
        } else if raw_index > 0 {
            let (prev_key, prev_value) = pairs[raw_index - 1];
            let prev_pair = source.make_pair(pair.mapping, prev_key, prev_value);
            edits.push(Edit {
                begin: source.value_end(&prev_pair),
                end: value_end,
                text: String::new(),
            });
        } else {
            // The only pair: clear everything between the braces, which
            // takes a trailing comma with it.
            let brace = source.text[source.nodes[pair.mapping].start..]
                .find('{')
                .map(|p| source.nodes[pair.mapping].start + p + 1)
                .unwrap_or(source.nodes[pair.mapping].start);
            edits.push(Edit {
                begin: brace,
                end: source.nodes[pair.mapping].end.saturating_sub(1),
                text: String::new(),
            });
        }
        return;
    }
    comment_out(
        source,
        source.line_at(key_begin),
        source.line_at(value_end.saturating_sub(1)),
        source.column_of(source.nodes[pair.key].start),
        edits,
    );
    // A section left without a key is commented out too, so the file
    // never holds a section with nothing in it.
    for depth in (2..=chain.len()).rev() {
        let parent = &chain[depth - 2];
        if source.pair_count(chain[depth - 1].mapping) != 1
            || source.is_flow_mapping(parent.mapping)
        {
            break;
        }
        let line = source.line_at(source.nodes[parent.key].start);
        comment_out(
            source,
            line,
            line,
            source.column_of(source.nodes[parent.key].start),
            edits,
        );
    }
}

// The file's settings: its top-level node, or None when it has none. A
// file that holds only a "---" marker has an empty value there.
fn settings(source: &Source) -> Option<usize> {
    match source.root {
        Some(root) if !source.is_null(root) => Some(root),
        _ => None,
    }
}

#[derive(Clone, Debug, Default)]
pub struct EditOutcome {
    pub text: String,
    pub error: String,
}

impl EditOutcome {
    pub fn ok(&self) -> bool {
        self.error.is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ValueOutcome {
    pub found: bool,
    pub value: String,
    pub error: String,
}

// Sets `key` to `scalar`, whose parsed value is `raw`, or unsets it when
// `scalar` is None. The result is parsed again and refused unless it
// differs from `text` in that key alone.
fn change(text: &str, key: &str, scalar: Option<&str>, raw: &str) -> EditOutcome {
    let Some(path) = split_key(key) else {
        return fail(key, "the key is not a dotted list of names");
    };
    let source = match Source::parse(text) {
        Ok(s) => s,
        Err(error) => return fail(key, &error),
    };
    let root = settings(&source);
    if let Some(root_id) = root {
        if !matches!(source.nodes[root_id].kind, NodeKind::Mapping { .. }) {
            return fail(key, "the top level of the file is not a list of settings");
        }
    }

    let mut chain: Vec<Pair> = Vec::new();
    let mut node: Option<usize> = root;
    while let Some(current) = node {
        if chain.len() >= path.len() {
            break;
        }
        let Some(pair) = source.find_pair(Some(current), &path[chain.len()]) else {
            break;
        };
        chain.push(pair);
        if pair.alias && chain.len() < path.len() {
            // The keys below an alias are written in another section's
            // lines, so changing one would change that section too.
            return fail(
                key,
                &format!(
                    "{} is a YAML alias, and a key below an alias cannot be changed on its own",
                    path[chain.len() - 1]
                ),
            );
        }
        node = Some(pair.value);
    }
    let depth = chain.len();
    let found = depth == path.len();

    let mut expected: BTreeMap<String, String> = BTreeMap::new();
    if let Some(root_id) = root {
        source.flatten_into(root_id, "", &mut expected);
    }
    let mut edits: Vec<Edit> = Vec::new();
    let mut container_replaced = false;
    match scalar {
        None => {
            if found {
                unset_value(&source, &chain, &mut edits);
            }
        }
        Some(scalar_text) => {
            if found {
                set_existing(&source, &chain[chain.len() - 1], scalar_text, &mut edits);
            } else {
                container_replaced =
                    set_missing(&source, root, &chain, &path, scalar_text, &mut edits);
            }
        }
    }

    let new_text = apply_edits(text, edits);

    let result_source = match Source::parse(&new_text) {
        Ok(s) => s,
        Err(_) => return fail(key, "the edit would leave the file unreadable"),
    };
    let mut actual: BTreeMap<String, String> = BTreeMap::new();
    if let Some(result_root) = settings(&result_source) {
        result_source.flatten_into(result_root, "", &mut actual);
    }
    erase_subtree(&join_path(&path, path.len()), &mut expected);
    if container_replaced {
        erase_subtree(&join_path(&path, depth), &mut expected);
    }
    for count in 1..path.len() {
        // A section on the way is a value before it has keys, and again
        // once its last key is gone.
        expected.remove(&join_path(&path, count));
        if scalar.is_none() {
            actual.remove(&join_path(&path, count));
        }
    }
    if scalar.is_some() {
        expected.insert(join_path(&path, path.len()), raw.to_string());
    }
    if actual != expected {
        return fail(key, "the edit would change other settings");
    }
    EditOutcome {
        text: new_text,
        error: String::new(),
    }
}

pub fn set_runtime_config_string(text: &str, key: &str, value: &str) -> EditOutcome {
    let scalar = quote_string(value);
    change(text, key, Some(&scalar), value)
}

pub fn unset_runtime_config_value(text: &str, key: &str) -> EditOutcome {
    change(text, key, None, "")
}

pub fn get_runtime_config_value(text: &str, key: &str) -> ValueOutcome {
    let mut result = ValueOutcome::default();
    let Some(path) = split_key(key) else {
        result.error = format!(
            "cannot read {key}: the key is not a dotted list of names"
        );
        return result;
    };
    let source = match Source::parse(text) {
        Ok(s) => s,
        Err(error) => {
            result.error = format!("cannot read {key}: {error}");
            return result;
        }
    };
    let mut node = settings(&source);
    for name in &path {
        node = source.find_pair(node, name).map(|pair| pair.value);
        if node.is_none() {
            return result;
        }
    }
    if let Some(node_id) = node {
        if let Some(value) = source.scalar_value(node_id) {
            if !source.is_null(node_id) {
                result.found = true;
                result.value = value.to_string();
            }
        }
    }
    result
}

// ------------------------------------------------------------------- FFI --

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn out_string(text: &str) -> *mut c_char {
    CString::new(text).unwrap_or_default().into_raw()
}

#[no_mangle]
pub extern "C" fn melon_rce_set(
    text: *const c_char,
    key: *const c_char,
    value: *const c_char,
) -> *mut c_char {
    if text.is_null() || key.is_null() || value.is_null() {
        return std::ptr::null_mut();
    }
    let outcome = set_runtime_config_string(&cstr(text), &cstr(key), &cstr(value));
    out_string(
        &json!({"text": outcome.text, "error": outcome.error}).to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_rce_unset(
    text: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    if text.is_null() || key.is_null() {
        return std::ptr::null_mut();
    }
    let outcome = unset_runtime_config_value(&cstr(text), &cstr(key));
    out_string(
        &json!({"text": outcome.text, "error": outcome.error}).to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_rce_get(
    text: *const c_char,
    key: *const c_char,
) -> *mut c_char {
    if text.is_null() || key.is_null() {
        return std::ptr::null_mut();
    }
    let outcome = get_runtime_config_value(&cstr(text), &cstr(key));
    out_string(
        &json!({
            "found": outcome.found,
            "value": outcome.value,
            "error": outcome.error,
        })
        .to_string(),
    )
}

#[no_mangle]
pub extern "C" fn melon_rce_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe {
            let _ = CString::from_raw(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(text: &str, key: &str, value: &str) -> String {
        let outcome = set_runtime_config_string(text, key, value);
        assert!(outcome.error.is_empty(), "set {key}: {}", outcome.error);
        outcome.text
    }

    fn unset(text: &str, key: &str) -> String {
        let outcome = unset_runtime_config_value(text, key);
        assert!(outcome.error.is_empty(), "unset {key}: {}", outcome.error);
        outcome.text
    }

    #[test]
    fn set_existing_value_preserves_rest() {
        let text = "graphics:\n  vsync: true\n  width: 1280\n# keep me\nwindow:\n  fullscreen: false\n";
        let out = set(text, "graphics.vsync", "false");
        assert_eq!(
            out,
            "graphics:\n  vsync: false\n  width: 1280\n# keep me\nwindow:\n  fullscreen: false\n"
        );
        let out = set(text, "window.fullscreen", "144");
        assert!(out.contains("fullscreen: 144"));
        assert!(out.contains("vsync: true"));
    }

    #[test]
    fn set_missing_key_adds_to_section() {
        let text = "graphics:\n  vsync: true\nwindow:\n  fullscreen: false\n";
        let out = set(text, "graphics.quality", "high");
        assert_eq!(
            out,
            "graphics:\n  vsync: true\n  quality: high\nwindow:\n  fullscreen: false\n"
        );
    }

    #[test]
    fn set_missing_section_appends() {
        let text = "window:\n  fullscreen: false\n";
        let out = set(text, "graphics.vsync", "true");
        assert!(out.starts_with("window:\n  fullscreen: false\n"));
        assert!(out.contains("graphics:\n  vsync: true\n"), "{out}");
    }

    #[test]
    fn set_missing_deep_path() {
        let text = "";
        let out = set(text, "a.b.c", "1");
        assert_eq!(out, "a:\n  b:\n    c: 1\n");
        let out = set("a: 1\n", "b.c", "2");
        assert_eq!(out, "a: 1\nb:\n  c: 2\n");
    }

    #[test]
    fn uncomment_commented_key() {
        let text = "graphics:\n  # Highland: x\n  # vsync: true\n  width: 1\n";
        let out = set(text, "graphics.vsync", "false");
        assert!(out.contains("  vsync: false"), "{out}");
        assert!(!out.contains("# vsync"), "{out}");
    }

    #[test]
    fn commented_section_chain() {
        let text = "# graphics:\n#   vsync: true\nwindow:\n  fullscreen: false\n";
        let out = set(text, "graphics.vsync", "false");
        assert!(out.contains("graphics:\n  vsync: false"), "{out}");
    }

    #[test]
    fn value_replaces_section() {
        let text = "graphics:\n  vsync: true\n  width: 1\nwindow:\n  fullscreen: false\n";
        let out = set(text, "graphics", "off");
        // Section lines stay as comments; the key gets the scalar.
        assert!(out.contains("graphics: off"), "{out}");
        assert!(out.contains("#   vsync: true") || out.contains("# vsync: true"), "{out}");
        assert!(out.contains("window:"), "{out}");
    }

    #[test]
    fn scalar_replaced_by_section() {
        let text = "graphics: off\nwindow:\n  fullscreen: false\n";
        let out = set(text, "graphics.vsync", "true");
        assert!(out.contains("graphics:\n  vsync: true"), "{out}");
        let got = get_runtime_config_value(&out, "graphics.vsync");
        assert!(got.found && got.value == "true");
    }

    #[test]
    fn unset_comments_out() {
        let text = "graphics:\n  vsync: true\n  width: 1\n";
        let out = unset(text, "graphics.vsync");
        assert!(out.contains("# vsync: true"), "{out}");
        let got = get_runtime_config_value(&out, "graphics.vsync");
        assert!(!got.found);
        // Unsetting the last key of a section comments the section too.
        let out = unset(text, "graphics.width");
        let out = unset(&out, "graphics.vsync");
        assert!(out.contains("# graphics:"), "{out}");
        let got = get_runtime_config_value(&out, "graphics");
        assert!(!got.found);
    }

    #[test]
    fn unset_missing_is_unchanged() {
        let text = "a: 1\n";
        assert_eq!(unset(text, "b.c"), text);
        assert_eq!(unset(text, "a.b"), text);
    }

    #[test]
    fn get_values() {
        let text = "graphics:\n  vsync: true\n  name: \"hello world\"\n";
        let got = get_runtime_config_value(text, "graphics.vsync");
        assert!(got.found && got.value == "true");
        let got = get_runtime_config_value(text, "graphics.name");
        assert!(got.found && got.value == "hello world");
        let got = get_runtime_config_value(text, "graphics");
        assert!(!got.found && got.error.is_empty());
        let got = get_runtime_config_value(text, "nope.deeper");
        assert!(!got.found && got.error.is_empty());
        let got = get_runtime_config_value("a: [1,\n", "a");
        assert!(!got.error.is_empty(), "{got:?}");
        assert!(got.error.starts_with("cannot read a: "), "{}", got.error);
    }

    #[test]
    fn invalid_keys_and_files() {
        for key in ["", "a..b", ".a", "a.", "a b", "a/b"] {
            let outcome = set_runtime_config_string("a: 1\n", key, "x");
            assert!(
                outcome.error.contains("the key is not a dotted list of names"),
                "{key}: {}",
                outcome.error
            );
        }
        let outcome = set_runtime_config_string("", "a", "x");
        assert!(outcome.error.is_empty());
        assert_eq!(outcome.text, "a: x\n");
        // Duplicate keys are refused by Check.
        let outcome = set_runtime_config_string("a: 1\na: 2\n", "a", "3");
        assert!(outcome.error.contains("is set twice"), "{}", outcome.error);
        // Top level not a mapping.
        let outcome = set_runtime_config_string("- 1\n- 2\n", "a", "3");
        assert!(outcome.error.contains("top level"), "{}", outcome.error);
        // Invalid YAML.
        let outcome = set_runtime_config_string("a: [1,\n", "a", "3");
        assert!(outcome.error.contains("not valid YAML"), "{}", outcome.error);
    }

    #[test]
    fn quoting_rules() {
        assert_eq!(quote_string("true"), "true");
        assert_eq!(quote_string("144"), "144");
        assert_eq!(quote_string("hello world"), "hello world");
        assert_eq!(quote_string("-leading"), "\"-leading\"");
        assert_eq!(quote_string(""), "\"\"");
        assert_eq!(quote_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_string("line\nbreak"), "\"line\\x0Abreak\"");
        let out = set("a: 1\n", "b", "needs: quote");
        assert!(out.contains("b: \"needs: quote\""), "{out}");
        // Round-trip: the quoted value reads back identical.
        let got = get_runtime_config_value(&out, "b");
        assert!(got.found && got.value == "needs: quote");
    }

    #[test]
    fn flow_mapping_edits() {
        let out = set("a: {b: 1, c: 2}\n", "a.b", "9");
        assert!(out.contains("b: 9"), "{out}");
        let out = set("a: {b: 1}\n", "a.c", "3");
        assert!(out.contains("c: 3"), "{out}");
        let out = unset("a: {b: 1, c: 2}\n", "a.b");
        assert!(!out.contains("b: 1"), "{out}");
        assert!(out.contains("c: 2"), "{out}");
    }

    #[test]
    fn crlf_preserved() {
        let text = "graphics:\r\n  vsync: true\r\n";
        let out = set(text, "graphics.width", "800");
        assert!(out.contains("\r\n"), "{out:?}");
        assert!(out.contains("width: 800"), "{out:?}");
        let got = get_runtime_config_value(&out, "graphics.width");
        assert!(got.found && got.value == "800");
    }

    #[test]
    fn alias_below_key_refused() {
        let text = "base: &base\n  x: 1\ngraphics: *base\n";
        let outcome = set_runtime_config_string(text, "graphics.x", "2");
        assert!(
            outcome.error.contains("is a YAML alias"),
            "{}",
            outcome.error
        );
        // The aliased value itself can be replaced.
        let out = set(text, "graphics", "off");
        assert!(out.contains("graphics: off"), "{out}");
    }
}
