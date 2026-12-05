//! A reader for the YAML a kubeconfig may use, parsing it as the PHP twin's Symfony parser
//! does (pinned by the `yaml.json` golden): block mappings and sequences, flow `{}` / `[]`
//! (JSON included), plain, single- and double-quoted scalars (over several lines too),
//! literal and folded block scalars, comments, anchors, aliases, `<<` merge keys, the
//! built-in tags, a `%YAML` header and `---` / `...` markers around one document.
//!
//! Plain scalars resolve as Symfony's do: `null` / `~` / empty, `true` / `false`, integers
//! (`0x` / `0o`, `_` separators), floats, timestamps (as Unix seconds) and everything else a
//! string. JSON has no infinity: `.inf` / `-.inf` / `.nan` become the strings PHP prints for
//! them (`INF`, `-INF`, `NAN`), which is what a kubeconfig field reads either way.

use std::collections::{HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Number, Value};

use crate::php;

/// Where the reader gave up (1-based line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct YamlError {
    pub(crate) line: usize,
}

type Parsed<T> = Result<T, YamlError>;

#[derive(Debug, Clone)]
struct Line {
    /// 1-based.
    number: usize,
    indent: usize,
    /// The content after the indent, comments removed.
    text: String,
    /// The raw line (block scalars keep their comments).
    raw: String,
}

/// Parses a kubeconfig document into JSON values.
pub(crate) fn parse(source: &str) -> Parsed<Value> {
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
    let mut pieces: Vec<String> = source.split('\n').map(str::to_owned).collect();
    let total = pieces.len();
    if source.ends_with('\n') {
        // The empty piece after the final line break is not a line.
        pieces.pop();
    }
    let mut keep = vec![true; pieces.len()];
    let empty = |piece: &str| {
        let trimmed = piece.trim_start_matches([' ', '\t']);
        trimmed.is_empty() || trimmed.starts_with('#')
    };
    // The `%YAML` header and the `---` that opens the document (alone, or with only a
    // directive or node properties after it) are not content.
    let mut first = pieces.iter().position(|piece| !empty(piece)).unwrap_or(pieces.len());
    if pieces.get(first).is_some_and(|piece| is_yaml_header(piece)) {
        keep[first] = false;
        first = (first + 1..pieces.len())
            .find(|index| !empty(&pieces[*index]))
            .unwrap_or(pieces.len());
    }
    if let Some(piece) = pieces.get(first)
        && marker(piece, "---")
    {
        let rest = piece[3..].trim_start_matches([' ', '\t']).to_owned();
        if rest.is_empty() || rest.starts_with(['%', '#']) || only_properties(&rest) {
            keep[first] = false;
            first = (first + 1..pieces.len())
                .find(|index| !empty(&pieces[*index]))
                .unwrap_or(pieces.len());
        } else if split_key(strip_comment(&rest)).is_some() || is_sequence_entry(&rest) {
            // A block collection can't start on the `---` line.
            return Err(YamlError { line: first + 1 });
        } else {
            pieces[first] = rest;
        }
    }
    // The root node's anchor: nothing can refer to it.
    if let Some(piece) = pieces.get_mut(first)
        && piece.starts_with('&')
    {
        let end = piece.find([' ', '\t']).unwrap_or(piece.len());
        *piece = piece[end..].trim_start_matches([' ', '\t']).to_owned();
    }
    // A closing `...` may only be followed by comments.
    if let Some(last) = (0..pieces.len())
        .rev()
        .find(|index| keep[*index] && !empty(&pieces[*index]))
        && marker(&pieces[last], "...")
        && pieces[last][3..]
            .trim_start_matches([' ', '\t'])
            .chars()
            .next()
            .is_none_or(|character| character == '#')
    {
        keep[last] = false;
    }
    let mut lines = Vec::new();
    for (index, raw) in pieces.iter().enumerate() {
        let number = index + 1;
        if !keep[index] {
            continue;
        }
        if marker(raw, "---") || marker(raw, "...") {
            return Err(YamlError { line: number });
        }
        let trimmed = raw.trim_start_matches(' ');
        if trimmed.starts_with('\t') && !trimmed.trim().is_empty() {
            return Err(YamlError { line: number });
        }
        lines.push(Line {
            number,
            indent: raw.len() - trimmed.len(),
            text: strip_comment(trimmed).trim_end().to_owned(),
            raw: raw.clone(),
        });
    }
    let mut parser = Parser {
        lines,
        at: 0,
        total,
        final_break: source.ends_with('\n'),
        anchors: HashMap::new(),
        alias_budget: MAX_ALIASED_NODES,
        depth: 0,
    };
    parser.skip_blank();
    if parser.at >= parser.lines.len() {
        return Ok(Value::Null);
    }
    let indent = parser.lines[parser.at].indent;
    let value = parser.node(indent)?;
    parser.skip_blank();
    if let Some(line) = parser.lines.get(parser.at) {
        return Err(YamlError { line: line.number });
    }
    Ok(value)
}

/// `%YAML 1.2` (or `%YAML:1.0`).
fn is_yaml_header(piece: &str) -> bool {
    piece
        .strip_prefix("%YAML")
        .and_then(|rest| rest.strip_prefix([' ', ':']))
        .is_some_and(|rest| rest.starts_with(|character: char| character.is_ascii_digit() || character == '.'))
}

/// A `---` / `...` document marker line.
fn marker(piece: &str, marker: &str) -> bool {
    piece
        .strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// Only node properties (`!tag`, `&anchor`), then nothing but a comment.
fn only_properties(text: &str) -> bool {
    strip_comment(text)
        .split_whitespace()
        .all(|token| token.starts_with(['!', '&']))
}

/// Whether every `[` and `{` outside quotes is closed.
fn closes(source: &str) -> bool {
    let mut depth = 0_i64;
    let mut quote: Option<char> = None;
    let mut previous = ' ';
    for character in source.chars() {
        match quote {
            Some('\'') if character == '\'' => quote = None,
            Some('"') if character == '"' && previous != '\\' => quote = None,
            None if character == '"' || character == '\'' => quote = Some(character),
            None if character == '[' || character == '{' => depth += 1,
            None if character == ']' || character == '}' => depth -= 1,
            Some(_) | None => {}
        }
        previous = character;
    }
    depth <= 0
}

/// The line without a trailing ` # comment` (a `#` inside quotes is content).
fn strip_comment(text: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut previous = ' ';
    for (index, character) in text.char_indices() {
        match quote {
            Some('\'') if character == '\'' => quote = None,
            Some('"') if character == '"' && previous != '\\' => quote = None,
            None if character == '#' && (previous == ' ' || previous == '\t' || index == 0) => return &text[..index],
            None if (character == '"' || character == '\'') && starts_scalar(&text[..index]) => quote = Some(character),
            Some(_) | None => {}
        }
        previous = if previous == '\\' && character == '\\' {
            ' '
        } else {
            character
        };
    }
    text
}

/// Whether a quote at this point opens a quoted scalar (rather than sitting inside a plain one).
fn starts_scalar(before: &str) -> bool {
    let before = before.trim_end();
    before.is_empty() || before.ends_with([':', '-', '[', '{', ',', '?'])
}

/// How deep collections and anchored nodes may nest. A kubeconfig needs a handful of levels;
/// a hostile one nested 100 000 deep would overflow the stack (Symfony's parser throws).
const MAX_DEPTH: usize = 256;

/// How many nodes aliases may copy in, in all. Every `*alias` is a deep copy, so nested
/// anchors grow tenfold per level (an "alias bomb"); PHP's copy-on-write arrays never expand.
const MAX_ALIASED_NODES: usize = 100_000;

/// Takes the nodes an alias copies in out of `budget`, or refuses once it is spent.
fn spend(budget: &mut usize, value: &Value) -> Result<(), ()> {
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        *budget = budget.checked_sub(1).ok_or(())?;
        match node {
            Value::Array(items) => stack.extend(items),
            Value::Object(map) => stack.extend(map.values()),
            _ => {}
        }
    }
    Ok(())
}

struct Parser {
    lines: Vec<Line>,
    at: usize,
    total: usize,
    /// Whether the source ends with a line break.
    final_break: bool,
    anchors: HashMap<String, Value>,
    /// The nodes aliases may still copy in.
    alias_budget: usize,
    /// How deep the node being read sits.
    depth: usize,
}

impl Parser {
    fn skip_blank(&mut self) {
        while self.lines.get(self.at).is_some_and(|line| line.text.is_empty()) {
            self.at += 1;
        }
    }

    fn error(&self) -> YamlError {
        YamlError {
            line: self.lines.get(self.at).map_or(self.total, |line| line.number),
        }
    }

    /// The node starting at the current line, which sits at `indent`.
    fn node(&mut self, indent: usize) -> Parsed<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error());
        }
        let value = self.nested_node(indent);
        self.depth -= 1;
        value
    }

    fn nested_node(&mut self, indent: usize) -> Parsed<Value> {
        self.skip_blank();
        let Some(line) = self.lines.get(self.at) else {
            return Ok(Value::Null);
        };
        if is_sequence_entry(&line.text) {
            return self.sequence(indent);
        }
        if split_key(&line.text).is_some() {
            return self.mapping(indent);
        }
        let number = line.number;
        let text = line.text.clone();
        self.at += 1;
        self.inline_value(&text, number, indent, false)
    }

    fn sequence(&mut self, indent: usize) -> Parsed<Value> {
        let mut items = Vec::new();
        loop {
            self.skip_blank();
            let Some(line) = self.lines.get(self.at) else {
                break;
            };
            if line.indent != indent || !is_sequence_entry(&line.text) {
                if line.indent > indent {
                    return Err(self.error());
                }
                break;
            }
            let rest = line.text[1..].trim_start().to_owned();
            let offset = line.text.len() - rest.len();
            if rest.is_empty() {
                self.at += 1;
                items.push(self.child(indent, true)?);
            } else if split_key(&rest).is_none() && !is_sequence_entry(&rest) {
                // A scalar, flow collection, block scalar or anchored node: its continuation
                // lines only have to sit deeper than the `-`.
                let number = line.number;
                self.at += 1;
                items.push(self.inline_value(&rest, number, indent, false)?);
            } else {
                // `- key: value` opens a mapping whose keys line up with `key`.
                let current = &mut self.lines[self.at];
                current.indent += offset;
                current.text = rest;
                current.raw = format!("{}{}", " ".repeat(current.indent), current.text);
                let nested = current.indent;
                items.push(self.node(nested)?);
            }
        }
        Ok(Value::Array(items))
    }

    /// The value under a `key:` or `-` with nothing after it: a deeper node, a sequence at
    /// the same indent (for a key), or null.
    fn child(&mut self, indent: usize, in_sequence: bool) -> Parsed<Value> {
        self.skip_blank();
        let Some(line) = self.lines.get(self.at) else {
            return Ok(Value::Null);
        };
        if line.indent > indent {
            let nested = line.indent;
            return self.node(nested);
        }
        if !in_sequence && line.indent == indent && is_sequence_entry(&line.text) {
            return self.sequence(indent);
        }
        Ok(Value::Null)
    }

    fn mapping(&mut self, indent: usize) -> Parsed<Value> {
        let mut map = Map::new();
        let mut merged = HashSet::new();
        loop {
            self.skip_blank();
            let Some(line) = self.lines.get(self.at) else {
                break;
            };
            if line.indent != indent {
                if line.indent > indent {
                    return Err(self.error());
                }
                break;
            }
            let number = line.number;
            let Some((key, rest)) = split_key(&line.text) else {
                if is_sequence_entry(&line.text) {
                    break;
                }
                return Err(self.error());
            };
            let merge = key == "<<";
            let key = key_name(&key, number)?;
            if map.contains_key(&key) && !merged.contains(&key) && !merge {
                return Err(self.error());
            }
            self.at += 1;
            let value = if rest.is_empty() {
                self.child(indent, false)?
            } else if rest.starts_with(['|', '>']) {
                self.block_scalar(&rest, indent, number)?
            } else {
                self.inline_value(&rest, number, indent, true)?
            };
            if merge {
                merge_into(&mut map, &mut merged, value).map_err(|()| YamlError { line: number })?;
            } else {
                merged.remove(&key);
                map.insert(key, value);
            }
        }
        Ok(Value::Object(map))
    }

    /// A value written on the line itself: flow collections may run on over the lines that
    /// follow, as may a quoted or plain scalar (folded with spaces). In a mapping, a plain
    /// scalar may not hold `: `.
    fn inline_value(&mut self, text: &str, number: usize, indent: usize, in_mapping: bool) -> Parsed<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(YamlError { line: number });
        }
        let value = self.inline(text, number, indent, in_mapping);
        self.depth -= 1;
        value
    }

    fn inline(&mut self, text: &str, number: usize, indent: usize, in_mapping: bool) -> Parsed<Value> {
        if let Some(rest) = text.strip_prefix('&') {
            let end = rest.find([' ', '\t', ',', '[', ']', '{', '}']).unwrap_or(rest.len());
            let (name, rest) = (&rest[..end], rest[end..].trim_start());
            if name.is_empty() {
                return Err(YamlError { line: number });
            }
            let value = if rest.is_empty() {
                // Under a key, a sequence at the key's indent is still its value.
                self.child(indent, !in_mapping)?
            } else {
                self.inline_value(rest, number, indent, in_mapping)?
            };
            self.anchors.insert(name.to_owned(), value.clone());
            return Ok(value);
        }
        if let Some(name) = text.strip_prefix('*') {
            let value = self.anchors.get(name.trim()).ok_or(YamlError { line: number })?;
            spend(&mut self.alias_budget, value).map_err(|()| YamlError { line: number })?;
            return Ok(value.clone());
        }
        if let Some((tag, header)) = tagged_block(text) {
            // A built-in tag on a block scalar applies to its text; other tags aren't enabled.
            if !tag.starts_with("!!") {
                return Err(YamlError { line: number });
            }
            let block = self.block_scalar(header, indent, number)?;
            return evaluate_tagged(tag, block.as_str().unwrap_or_default()).map_err(|()| YamlError { line: number });
        }
        if text.starts_with('!') {
            return tagged(text).map_err(|()| YamlError { line: number });
        }
        if text.starts_with(['{', '[']) {
            let mut source = text.to_owned();
            loop {
                let mut flow = Flow::with_anchors(&source, std::mem::take(&mut self.anchors));
                flow.alias_budget = self.alias_budget;
                flow.depth = self.depth;
                let parsed = flow.value();
                self.anchors = std::mem::take(&mut flow.anchors);
                self.alias_budget = flow.alias_budget;
                match parsed {
                    Ok(value) => {
                        flow.whitespace();
                        if flow.at < flow.chars.len() {
                            return Err(YamlError { line: number });
                        }
                        return Ok(value);
                    }
                    // Symfony gathers the lines until the brackets close before it parses them.
                    Err(FlowError::Incomplete | FlowError::Invalid) if !closes(&source) => {
                        let Some(next) = self.lines.get(self.at) else {
                            return Err(YamlError { line: self.total });
                        };
                        source.push(' ');
                        source.push_str(next.text.trim());
                        self.at += 1;
                    }
                    Err(_) => return Err(YamlError { line: number }),
                }
            }
        }
        if text.starts_with(['"', '\'']) {
            return self.quoted_value(text, number, indent);
        }
        if text.starts_with(['|', '>']) {
            return self.block_scalar(text, indent, number);
        }
        if text.starts_with(['@', '`', '%']) {
            return Err(YamlError { line: number });
        }
        let mut scalar = text.to_owned();
        let mut last = number;
        while let Some(next) = self.lines.get(self.at) {
            if next.text.is_empty() || next.indent <= indent || split_key(&next.text).is_some() {
                break;
            }
            scalar.push(' ');
            scalar.push_str(next.text.trim());
            last = next.number;
            self.at += 1;
        }
        let value = resolve(&scalar).map_err(|()| YamlError { line: last })?;
        if in_mapping && value.as_str().is_some_and(|string| string.contains(": ")) {
            return Err(YamlError { line: last });
        }
        Ok(value)
    }

    /// A quoted scalar, over the lines that follow while it is open; they must sit deeper
    /// than the node holding it.
    fn quoted_value(&mut self, text: &str, number: usize, indent: usize) -> Parsed<Value> {
        let mut source = text.to_owned();
        let mut last = number;
        loop {
            let mut flow = Flow::new(&source);
            match flow.quoted() {
                Ok(value) => {
                    flow.whitespace();
                    if flow.peek().is_some_and(|character| character != '#') {
                        return Err(YamlError { line: last });
                    }
                    return Ok(Value::String(value));
                }
                Err(FlowError::Incomplete) => {
                    let Some(next) = self.lines.get(self.at) else {
                        return Err(YamlError { line: self.total });
                    };
                    if !next.raw.trim().is_empty() && next.indent <= indent {
                        return Err(YamlError { line: next.number });
                    }
                    source.push('\n');
                    source.push_str(next.raw.trim());
                    last = next.number;
                    self.at += 1;
                }
                Err(FlowError::Invalid | FlowError::TooLarge) => return Err(YamlError { line: last }),
            }
        }
    }

    fn block_scalar(&mut self, header: &str, indent: usize, number: usize) -> Parsed<Value> {
        let literal = header.starts_with('|');
        let mut chomp = ' ';
        let mut explicit = None;
        for character in header[1..].chars() {
            match character {
                '-' | '+' if chomp == ' ' => chomp = character,
                '1'..='9' if explicit.is_none() => explicit = character.to_digit(10).map(|digit| digit as usize),
                // Symfony reads a bad header as a plain scalar, which `|` / `>` may not start:
                // it fails on the scalar's last line.
                _ => {
                    let mut last = number;
                    while let Some(next) = self.lines.get(self.at) {
                        if next.text.is_empty() || next.indent <= indent || split_key(&next.text).is_some() {
                            break;
                        }
                        last = next.number;
                        self.at += 1;
                    }
                    return Err(YamlError { line: last });
                }
            }
        }
        let mut content: Vec<String> = Vec::new();
        let mut block_indent = explicit.map(|digit| indent + digit);
        while let Some(line) = self.lines.get(self.at) {
            let raw = line.raw.as_str();
            if raw.trim().is_empty() {
                content.push(String::new());
                self.at += 1;
                continue;
            }
            let current = raw.len() - raw.trim_start_matches(' ').len();
            let wanted = *block_indent.get_or_insert(current);
            if current < wanted || current <= indent {
                break;
            }
            content.push(raw[wanted..].to_owned());
            self.at += 1;
        }
        // Trailing blank lines belong to the chomping, not to whatever follows.
        let trailing = content.iter().rev().take_while(|line| line.is_empty()).count();
        let body = &content[..content.len() - trailing];
        let mut text = if literal { body.join("\n") } else { fold(body) };
        // The document's last line may end without a line break: then the block has one less.
        let breaks = usize::from(!body.is_empty()) + trailing;
        let breaks = if self.at >= self.lines.len() && !self.final_break {
            breaks.saturating_sub(1)
        } else {
            breaks
        };
        match chomp {
            '-' => {}
            '+' => text.push_str(&"\n".repeat(breaks)),
            _ => {
                if !body.is_empty() && breaks > 0 {
                    text.push('\n');
                }
            }
        }
        Ok(Value::String(text))
    }
}

/// Folded block scalar lines: single breaks become spaces, blank lines stay breaks, and
/// more-indented lines keep theirs.
fn fold(lines: &[String]) -> String {
    let mut text = String::new();
    let mut previous_blank = true;
    let mut previous_indented = false;
    for line in lines {
        let indented = line.starts_with([' ', '\t']);
        if line.is_empty() {
            text.push('\n');
            previous_blank = true;
            continue;
        }
        if !previous_blank {
            text.push(if indented || previous_indented { '\n' } else { ' ' });
        }
        text.push_str(line);
        previous_blank = false;
        previous_indented = indented;
    }
    text
}

fn is_sequence_entry(text: &str) -> bool {
    text == "-" || text.starts_with("- ")
}

/// `key: rest` (or `key:` alone), with the key still quoted when it was.
fn split_key(text: &str) -> Option<(String, String)> {
    if text.starts_with(['{', '[', '-', '|', '>']) && !text.starts_with("-:") {
        return None;
    }
    let bytes = text.as_bytes();
    let end = if text.starts_with(['"', '\'']) {
        let mut flow = Flow::new(text);
        flow.quoted().ok()?;
        flow.whitespace();
        let at = flow.byte_offset();
        (bytes.get(at) == Some(&b':')).then_some(at)?
    } else {
        let mut found = None;
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b':' && matches!(bytes.get(index + 1), None | Some(b' ' | b'\t')) {
                found = Some(index);
                break;
            }
        }
        found?
    };
    let rest = text[end + 1..].trim().to_owned();
    Some((text[..end].trim_end().to_owned(), rest))
}

fn key_name(key: &str, number: usize) -> Parsed<String> {
    if key.starts_with(['"', '\'']) {
        return Flow::new(key).quoted().map_err(|_| YamlError { line: number });
    }
    if key.is_empty() || key.starts_with(['&', '*', '!', '?']) {
        return Err(YamlError { line: number });
    }
    Ok(key_string(resolve(key).map_err(|()| YamlError { line: number })?))
}

/// A resolved key as PHP's array key prints it.
fn key_string(value: Value) -> String {
    match value {
        Value::String(string) => string,
        Value::Null => String::new(),
        Value::Bool(flag) => if flag { "1" } else { "0" }.to_owned(),
        other => php::scalar_to_string(&other).unwrap_or_default(),
    }
}

/// A `<<` merge key: the mapping (or each of a list of mappings) adds the keys the
/// mapping doesn't hold yet; keys set later still replace them.
fn merge_into(map: &mut Map<String, Value>, merged: &mut HashSet<String>, value: Value) -> Result<(), ()> {
    let sources = match value {
        Value::Object(source) => vec![source],
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::Object(source) => Ok(source),
                _ => Err(()),
            })
            .collect::<Result<_, _>>()?,
        _ => return Err(()),
    };
    for source in sources {
        for (key, value) in source {
            if !map.contains_key(&key) {
                merged.insert(key.clone());
                map.insert(key, value);
            }
        }
    }
    Ok(())
}

/// A plain scalar's value, resolved as Symfony's parser does (`Inline::evaluateScalar`).
/// Fails for a timestamp that names no real date.
fn resolve(scalar: &str) -> Result<Value, ()> {
    let lower = scalar.to_ascii_lowercase();
    match lower.as_str() {
        "" | "~" | "null" => return Ok(Value::Null),
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        _ => {}
    }
    if let Some(octal) = signed_radix(scalar, "0o", 8) {
        return Ok(octal);
    }
    if !scalar.starts_with(['+', '-', '.']) && !scalar.starts_with(|character: char| character.is_ascii_digit()) {
        return Ok(Value::String(scalar.to_owned()));
    }
    let mut cleaned = scalar.to_owned();
    let digits = scalar.strip_prefix(['+', '-']).unwrap_or(scalar);
    if digits.starts_with(|character: char| character.is_ascii_digit())
        && digits.bytes().all(|byte| byte.is_ascii_digit() || byte == b'_')
    {
        cleaned = scalar.replace('_', "");
        if cleaned.starts_with('+') {
            cleaned.remove(0);
        }
    }
    let unsigned = cleaned.strip_prefix('-').unwrap_or(&cleaned);
    if !unsigned.is_empty() && unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
        // An integer PHP can hold, written as PHP would print it; else the string.
        return Ok(match cleaned.parse::<i64>() {
            Ok(number) if number.to_string() == cleaned => Value::Number(number.into()),
            _ => Value::String(cleaned),
        });
    }
    if php::is_numeric(&cleaned) {
        return Ok(cleaned
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map_or(Value::String(cleaned), Value::Number));
    }
    if let Some(hex) = cleaned
        .strip_prefix("0x")
        .filter(|hex| !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'_'))
    {
        return Ok(radix_value(&hex.replace('_', ""), 16, false));
    }
    match lower.as_str() {
        ".inf" => return Ok(Value::String("INF".to_owned())),
        ".nan" => return Ok(Value::String("NAN".to_owned())),
        "-.inf" => return Ok(Value::String("-INF".to_owned())),
        _ => {}
    }
    if let Some(float) = underscored_float(&cleaned) {
        return Ok(float);
    }
    if let Some(timestamp) = timestamp(&cleaned) {
        return timestamp;
    }
    Ok(Value::String(cleaned))
}

/// `[+-]?<prefix><digits and _>` in `radix`.
fn signed_radix(scalar: &str, prefix: &str, radix: u32) -> Option<Value> {
    let (negative, rest) = match scalar.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, scalar.strip_prefix('+').unwrap_or(scalar)),
    };
    let digits = rest.strip_prefix(prefix)?;
    if digits.is_empty()
        || !digits
            .chars()
            .all(|character| character == '_' || character.is_digit(radix))
    {
        return None;
    }
    Some(radix_value(&digits.replace('_', ""), radix, negative))
}

/// PHP's `octdec()` / `hexdec()`: an integer, or a float past `i64`.
fn radix_value(digits: &str, radix: u32, negative: bool) -> Value {
    let sign = if negative { -1 } else { 1 };
    if let Ok(number) = i64::from_str_radix(if digits.is_empty() { "0" } else { digits }, radix) {
        return Value::Number((sign * number).into());
    }
    let float = digits
        .chars()
        .filter_map(|character| character.to_digit(radix))
        .fold(0.0_f64, |total, digit| total * f64::from(radix) + f64::from(digit));
    Number::from_f64(if negative { -float } else { float }).map_or(Value::Null, Value::Number)
}

/// `[+-]?[0-9][0-9_]*(\.[0-9_]+)?` as a float.
fn underscored_float(scalar: &str) -> Option<Value> {
    let unsigned = scalar.strip_prefix(['+', '-']).unwrap_or(scalar);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit() || byte == b'_');
    if !whole.starts_with(|character: char| character.is_ascii_digit())
        || !digits(whole)
        || fraction.is_some_and(|fraction| !digits(fraction))
    {
        return None;
    }
    scalar
        .replace('_', "")
        .parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .map(Value::Number)
}

/// A YAML timestamp as Unix seconds (a float when it has a fraction), with PHP's
/// `DateTimeImmutable` rules: UTC unless a zone is given, a day past the month's end rolls
/// over, an impossible field fails.
fn timestamp(scalar: &str) -> Option<Result<Value, ()>> {
    let bytes = scalar.as_bytes();
    let mut at = 0;
    let number = |at: &mut usize, min: usize, max: usize| -> Option<i64> {
        let start = *at;
        while *at < bytes.len() && *at - start < max && bytes[*at].is_ascii_digit() {
            *at += 1;
        }
        (*at - start >= min).then(|| scalar[start..*at].parse().ok()).flatten()
    };
    let expect = |at: &mut usize, byte: u8| -> Option<()> { (bytes.get(*at) == Some(&byte)).then(|| *at += 1) };
    let year = number(&mut at, 4, 4)?;
    expect(&mut at, b'-')?;
    let month = number(&mut at, 1, 2)?;
    expect(&mut at, b'-')?;
    let day = number(&mut at, 1, 2)?;
    let (mut hour, mut minute, mut second, mut micros, mut offset) = (0, 0, 0, 0, 0);
    if at < bytes.len() {
        if matches!(bytes[at], b'T' | b't') {
            at += 1;
        } else {
            let start = at;
            while at < bytes.len() && matches!(bytes[at], b' ' | b'\t') {
                at += 1;
            }
            if at == start {
                return None;
            }
        }
        hour = number(&mut at, 1, 2)?;
        expect(&mut at, b':')?;
        minute = number(&mut at, 2, 2)?;
        expect(&mut at, b':')?;
        second = number(&mut at, 2, 2)?;
        if expect(&mut at, b'.').is_some() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            let fraction = format!("{:0<6}", &scalar[start..at]);
            micros = fraction[..6].parse::<i64>().ok()?;
        }
        while at < bytes.len() && matches!(bytes[at], b' ' | b'\t') {
            at += 1;
        }
        if at < bytes.len() {
            if bytes[at] == b'Z' {
                at += 1;
            } else {
                let sign = match bytes[at] {
                    b'+' => 1,
                    b'-' => -1,
                    _ => return None,
                };
                at += 1;
                let zone_hours = number(&mut at, 1, 2)?;
                let zone_minutes = if expect(&mut at, b':').is_some() {
                    number(&mut at, 2, 2)?
                } else {
                    0
                };
                offset = sign * (zone_hours * 3600 + zone_minutes * 60);
            }
        }
        if at != bytes.len() {
            return None;
        }
    }
    if !(1..=12).contains(&month) || day > 31 || hour > 24 || minute > 59 || second > 60 {
        return Some(Err(()));
    }
    let seconds = (days_from_civil(year, month) + day - 1) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    if micros == 0 {
        return Some(Ok(Value::Number(seconds.into())));
    }
    #[allow(clippy::cast_precision_loss)] // As PHP's `U + u / 1e6`.
    let float = seconds as f64 + micros as f64 / 1e6;
    Some(Ok(Number::from_f64(float).map_or(Value::Null, Value::Number)))
}

/// Days from 1970-01-01 to the first of `month` in `year` (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `<tag> <block scalar header>` (`!!str |-`).
fn tagged_block(text: &str) -> Option<(&str, &str)> {
    let (tag, header) = text.split_once([' ', '\t'])?;
    let header = header.trim_start();
    let named = tag.len() > 1 && !tag[1..].contains('!') || tag.starts_with("!!") && tag.len() > 2;
    let block = header.starts_with(['|', '>'])
        && header[1..]
            .chars()
            .all(|character| matches!(character, '-' | '+' | '1'..='9'));
    (tag.starts_with('!') && named && block).then_some((tag, header))
}

/// Symfony's `Inline::evaluateTaggedScalar`: a built-in tag applied to a block scalar's
/// text (whose one trailing line break PCRE's `$` lets through).
fn evaluate_tagged(tag: &str, value: &str) -> Result<Value, ()> {
    let line = value.strip_suffix('\n').unwrap_or(value);
    match tag {
        "!!str" => Ok(Value::String(value.to_owned())),
        "!!binary" => tagged(&format!("!!binary {value}")),
        "!!null" if ["", "~", "null", "Null", "NULL"].contains(&value) => Ok(Value::Null),
        "!!bool" => match value {
            "true" | "True" | "TRUE" => Ok(Value::Bool(true)),
            "false" | "False" | "FALSE" => Ok(Value::Bool(false)),
            _ => Err(()),
        },
        "!!int" | "!!float" if !line.contains('\n') && !line.starts_with(['"', '\'']) => {
            tagged(&format!("{tag} {line}"))
        }
        _ => Err(()),
    }
}

/// A tagged scalar (`!!str 1`, `!!int '7'`, `! x`, ...), as Symfony resolves the built-in
/// tags; `!php/*` tags are null (no object or constant support), any other tag fails.
fn tagged(text: &str) -> Result<Value, ()> {
    let untagged = |offset: usize| -> Result<String, ()> {
        let value = &text[offset..];
        if !value.starts_with(['"', '\'']) {
            return Ok(value.to_owned());
        }
        let mut flow = Flow::new(value);
        let unquoted = flow.quoted().map_err(drop)?;
        if flow.at != flow.chars.len() {
            return Err(());
        }
        Ok(unquoted)
    };
    match text {
        "!!str" | "!!binary" => return Ok(Value::String(String::new())),
        "!!null" => return Ok(Value::Null),
        _ => {}
    }
    if let Some(value) = text.strip_prefix("!!str ") {
        let mut flow = Flow::new(value);
        return Ok(Value::String(match flow.quoted() {
            Ok(unquoted) if value.starts_with(['"', '\'']) => unquoted,
            _ => value.to_owned(),
        }));
    }
    if let Some(value) = text.strip_prefix("! ") {
        return Ok(Value::String(value.to_owned()));
    }
    if text.starts_with("!php/object") || text.starts_with("!php/const") || text.starts_with("!php/enum") {
        return Ok(Value::Null);
    }
    if text.starts_with("!!null ") {
        let value = untagged(7)?;
        return if ["", "~", "null", "Null", "NULL"].contains(&value.as_str()) {
            Ok(Value::Null)
        } else {
            Err(())
        };
    }
    if text.starts_with("!!bool ") {
        return match untagged(7)?.as_str() {
            "true" | "True" | "TRUE" => Ok(Value::Bool(true)),
            "false" | "False" | "FALSE" => Ok(Value::Bool(false)),
            _ => Err(()),
        };
    }
    if text.starts_with("!!int ") {
        let value = untagged(6)?;
        let number = if let Some(octal) = value
            .strip_prefix("0o")
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| (b'0'..=b'7').contains(&byte)))
        {
            i64::from_str_radix(octal, 8).ok()
        } else if let Some(hex) = value
            .strip_prefix("0x")
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            i64::from_str_radix(hex, 16).ok()
        } else {
            let unsigned = value.strip_prefix(['+', '-']).unwrap_or(&value);
            if unsigned.is_empty() || !unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(());
            }
            value.trim_start_matches('+').parse::<i64>().ok()
        };
        return number.map(|number| Value::Number(number.into())).ok_or(());
    }
    if text.starts_with("!!float ") {
        let value = untagged(8)?;
        return match value.as_str() {
            ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => Ok(Value::String("INF".to_owned())),
            "-.inf" | "-.Inf" | "-.INF" => Ok(Value::String("-INF".to_owned())),
            ".nan" | ".NaN" | ".NAN" => Ok(Value::String("NAN".to_owned())),
            _ if php::is_numeric(&value) && value.trim() == value => value
                .parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .map(Value::Number)
                .ok_or(()),
            _ => Err(()),
        };
    }
    if let Some(value) = text.strip_prefix("!!binary ") {
        let data: String = value.chars().filter(|character| !character.is_whitespace()).collect();
        if data.is_empty() {
            return Ok(Value::String(String::new()));
        }
        if !data.len().is_multiple_of(4) {
            return Err(());
        }
        let bytes = STANDARD.decode(&data).map_err(drop)?;
        return Ok(Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    }
    Err(())
}

enum FlowError {
    /// The text ended inside a collection (more lines may close it).
    Incomplete,
    Invalid,
    /// Nested past [`MAX_DEPTH`] or aliased past [`MAX_ALIASED_NODES`]: more lines can't help.
    TooLarge,
}

/// Flow collections and quoted scalars.
struct Flow {
    chars: Vec<char>,
    at: usize,
    anchors: HashMap<String, Value>,
    alias_budget: usize,
    depth: usize,
}

impl Flow {
    fn new(text: &str) -> Self {
        Self::with_anchors(text, HashMap::new())
    }

    fn with_anchors(text: &str, anchors: HashMap<String, Value>) -> Self {
        Self {
            chars: text.chars().collect(),
            at: 0,
            anchors,
            alias_budget: MAX_ALIASED_NODES,
            depth: 0,
        }
    }

    fn byte_offset(&self) -> usize {
        self.chars[..self.at].iter().map(|character| character.len_utf8()).sum()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    fn value(&mut self) -> Result<Value, FlowError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(FlowError::TooLarge);
        }
        let value = self.nested_value();
        self.depth -= 1;
        value
    }

    fn nested_value(&mut self) -> Result<Value, FlowError> {
        self.whitespace();
        match self.peek() {
            None => Err(FlowError::Incomplete),
            Some('{') => self.map(),
            Some('[') => self.list(),
            Some('"' | '\'') => self.quoted().map(Value::String),
            Some('&') => {
                self.at += 1;
                let name = self.name();
                if name.is_empty() {
                    return Err(FlowError::Invalid);
                }
                self.whitespace();
                let value = match self.peek() {
                    Some(',' | ']' | '}') | None => Value::Null,
                    _ => self.value()?,
                };
                self.anchors.insert(name, value.clone());
                Ok(value)
            }
            Some('*') => {
                self.at += 1;
                let name = self.name();
                let value = self.anchors.get(&name).ok_or(FlowError::Invalid)?;
                spend(&mut self.alias_budget, value).map_err(|()| FlowError::TooLarge)?;
                Ok(value.clone())
            }
            Some('!') => tagged(&self.plain(false)).map_err(|()| FlowError::Invalid),
            Some('@' | '`' | '%' | '|' | '>') => Err(FlowError::Invalid),
            Some(_) => resolve(&self.plain(false)).map_err(|()| FlowError::Invalid),
        }
    }

    /// An anchor or alias name: up to whitespace or a flow indicator.
    fn name(&mut self) -> String {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|character| !character.is_whitespace() && !matches!(character, ',' | '[' | ']' | '{' | '}'))
        {
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect()
    }

    fn plain(&mut self, key: bool) -> String {
        let start = self.at;
        while let Some(character) = self.peek() {
            if matches!(character, ',' | ']' | '}' | '[' | '{') {
                break;
            }
            if character == ':'
                && (key
                    || self
                        .chars
                        .get(self.at + 1)
                        .is_none_or(|next| next.is_whitespace() || matches!(next, ',' | ']' | '}')))
            {
                break;
            }
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect::<String>().trim().to_owned()
    }

    fn list(&mut self) -> Result<Value, FlowError> {
        self.at += 1;
        let mut items = Vec::new();
        loop {
            self.whitespace();
            match self.peek() {
                None => return Err(FlowError::Incomplete),
                Some(']') => {
                    self.at += 1;
                    return Ok(Value::Array(items));
                }
                _ => {}
            }
            let item = self.value()?;
            self.whitespace();
            // `[key: value]` holds a single-pair mapping; its value runs to the next `,` / `]`.
            let item = if self.peek() == Some(':') && !matches!(item, Value::Array(_) | Value::Object(_)) {
                self.at += 1;
                self.whitespace();
                let value = match self.peek() {
                    Some(',' | ']') => Value::Null,
                    Some('[' | '{' | '"' | '\'' | '&' | '*') => self.value()?,
                    _ => {
                        let start = self.at;
                        while self.peek().is_some_and(|character| !matches!(character, ',' | ']')) {
                            self.at += 1;
                        }
                        resolve(self.chars[start..self.at].iter().collect::<String>().trim())
                            .map_err(|()| FlowError::Invalid)?
                    }
                };
                let mut pair = Map::new();
                pair.insert(key_string(item), value);
                Value::Object(pair)
            } else {
                item
            };
            items.push(item);
            self.whitespace();
            match self.peek() {
                None => return Err(FlowError::Incomplete),
                Some(',') => self.at += 1,
                Some(']') => {}
                Some(_) => return Err(FlowError::Invalid),
            }
        }
    }

    fn map(&mut self) -> Result<Value, FlowError> {
        self.at += 1;
        let mut map = Map::new();
        let mut merged = HashSet::new();
        loop {
            self.whitespace();
            let (key, merge) = match self.peek() {
                None => return Err(FlowError::Incomplete),
                Some('}') => {
                    self.at += 1;
                    return Ok(Value::Object(map));
                }
                Some('"' | '\'') => (self.quoted()?, false),
                Some('{' | '[' | '&' | '*' | '!' | '?') => return Err(FlowError::Invalid),
                Some(_) => {
                    let plain = self.plain(true);
                    let merge = plain == "<<";
                    (key_string(resolve(&plain).map_err(|()| FlowError::Invalid)?), merge)
                }
            };
            self.whitespace();
            let value = match self.peek() {
                None => return Err(FlowError::Incomplete),
                Some(':') => {
                    self.at += 1;
                    self.whitespace();
                    match self.peek() {
                        Some(',' | '}') => Value::Null,
                        _ => self.value()?,
                    }
                }
                Some(_) => return Err(FlowError::Invalid),
            };
            if merge {
                merge_into(&mut map, &mut merged, value).map_err(|()| FlowError::Invalid)?;
            } else {
                if map.contains_key(&key) && !merged.remove(&key) {
                    return Err(FlowError::Invalid);
                }
                map.insert(key, value);
            }
            self.whitespace();
            match self.peek() {
                None => return Err(FlowError::Incomplete),
                Some(',') => self.at += 1,
                Some('}') => {}
                Some(_) => return Err(FlowError::Invalid),
            }
        }
    }

    fn quoted(&mut self) -> Result<String, FlowError> {
        let Some(quote) = self.peek() else {
            return Err(FlowError::Incomplete);
        };
        self.at += 1;
        let mut text = String::new();
        loop {
            let Some(character) = self.peek() else {
                return Err(FlowError::Incomplete);
            };
            self.at += 1;
            if character == '\n' {
                self.fold(&mut text);
                continue;
            }
            match (quote, character) {
                ('"', '\\') if self.peek() == Some('\n') => {
                    // An escaped line break joins the lines with nothing between them.
                    self.at += 1;
                    while self.peek().is_some_and(|next| next == ' ' || next == '\t') {
                        self.at += 1;
                    }
                }
                ('\'', '\'') => {
                    if self.peek() == Some('\'') {
                        self.at += 1;
                        text.push('\'');
                    } else {
                        return Ok(text);
                    }
                }
                ('"', '"') => return Ok(text),
                ('"', '\\') => text.push(self.escape()?),
                _ => text.push(character),
            }
        }
    }

    /// A line break inside a quoted scalar: one becomes a space, each blank line after it a
    /// line break; the spaces around it go.
    fn fold(&mut self, text: &mut String) {
        while text.ends_with([' ', '\t']) {
            text.pop();
        }
        let mut breaks = 1;
        loop {
            while self.peek().is_some_and(|next| next == ' ' || next == '\t') {
                self.at += 1;
            }
            if self.peek() == Some('\n') {
                self.at += 1;
                breaks += 1;
            } else {
                break;
            }
        }
        if breaks == 1 {
            text.push(' ');
        } else {
            text.push_str(&"\n".repeat(breaks - 1));
        }
    }

    fn escape(&mut self) -> Result<char, FlowError> {
        let Some(character) = self.peek() else {
            return Err(FlowError::Incomplete);
        };
        self.at += 1;
        let hex = |flow: &mut Self, digits: usize| -> Result<char, FlowError> {
            let code: String = flow
                .chars
                .get(flow.at..flow.at + digits)
                .ok_or(FlowError::Invalid)?
                .iter()
                .collect();
            flow.at += digits;
            u32::from_str_radix(&code, 16)
                .ok()
                .and_then(char::from_u32)
                .ok_or(FlowError::Invalid)
        };
        Ok(match character {
            '0' => '\0',
            'a' => '\u{7}',
            'b' => '\u{8}',
            't' | '\t' => '\t',
            'n' => '\n',
            'v' => '\u{b}',
            'f' => '\u{c}',
            'r' => '\r',
            'e' => '\u{1b}',
            ' ' => ' ',
            '"' => '"',
            '/' => '/',
            '\\' => '\\',
            'N' => '\u{85}',
            '_' => '\u{a0}',
            'L' => '\u{2028}',
            'P' => '\u{2029}',
            'x' => hex(self, 2)?,
            'u' => hex(self, 4)?,
            'U' => hex(self, 8)?,
            _ => return Err(FlowError::Invalid),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn block_maps_and_lists() {
        let yaml =
            "a: 1\nb:\n  c: true\n  d: [x, 'y', \"z\"]\nlist:\n- name: one\n  value: ~\n-   two\n- - nested\nempty:\n";
        assert_eq!(
            parse(yaml).unwrap(),
            json!({"a": 1, "b": {"c": true, "d": ["x", "y", "z"]}, "list": [{"name": "one", "value": null}, "two", ["nested"]], "empty": null})
        );
    }

    #[test]
    fn scalars_resolve_like_symfony() {
        assert_eq!(resolve("no"), Ok(json!("no")));
        assert_eq!(resolve("TRUE"), Ok(json!(true)));
        assert_eq!(resolve("0123"), Ok(json!("0123")));
        assert_eq!(resolve("-7"), Ok(json!(-7)));
        assert_eq!(resolve("1.5"), Ok(json!(1.5)));
        assert_eq!(resolve("https://x:1"), Ok(json!("https://x:1")));
        assert_eq!(
            resolve("0xFFFFFFFFFFFFFFFFFF"),
            Ok(json!(4_722_366_482_869_645_213_695.0))
        );
        assert_eq!(resolve("-0o7"), Ok(json!(-7)));
        assert_eq!(resolve("2001-13-01"), Err(()));
        assert_eq!(resolve("2001-12-14 21:59:43 +5"), Ok(json!(1_008_349_183)));
        assert_eq!(resolve("2001-12-14x"), Ok(json!("2001-12-14x")));
    }

    #[test]
    fn block_scalars_chomp() {
        assert_eq!(
            parse("a: |\n  one\n  two\n\nb: x").unwrap(),
            json!({"a": "one\ntwo\n", "b": "x"})
        );
        assert_eq!(parse("a: |-\n  one\n").unwrap(), json!({"a": "one"}));
        assert_eq!(parse("a: |+\n  one\n\n").unwrap(), json!({"a": "one\n\n"}));
        assert_eq!(
            parse("a: >\n  one\n  two\n\n  three\n").unwrap(),
            json!({"a": "one two\nthree\n"})
        );
    }

    #[test]
    fn comments_and_quotes() {
        assert_eq!(
            parse("a: 'x # y' # c\nb: \"q\\\"\" #\n# whole\nc: d#e").unwrap(),
            json!({"a": "x # y", "b": "q\"", "c": "d#e"})
        );
        assert_eq!(parse("'k': 'it''s'").unwrap(), json!({"k": "it's"}));
    }

    #[test]
    fn invalid_yaml_is_refused() {
        assert_eq!(parse("a: x\nb: *anchor").unwrap_err().line, 2);
        assert_eq!(parse("a: 1\n---\nb: 2").unwrap_err().line, 2);
        assert_eq!(parse("a: 1\na: 2").unwrap_err().line, 2);
        assert_eq!(parse("a: [x\n").unwrap_err().line, 2);
        assert_eq!(parse("a: [x\n  b: c\n").unwrap_err().line, 3);
        assert_eq!(parse("a:\n\tb: 1").unwrap_err().line, 2);
        assert_eq!(parse("a: 1\n  b: 2").unwrap_err().line, 2);
    }

    #[test]
    fn an_alias_bomb_is_refused_not_expanded() {
        // Six levels of ten aliases each would copy in a million nodes.
        let mut block = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        let mut flow = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        for level in 1..=6 {
            let previous = format!("*a{}", level - 1);
            let items = [previous.as_str(); 10].join(", ");
            block.extend([format!("a{level}: &a{level} [{items}]\n")]);
            flow.extend([format!("a{level}: &a{level}\n")]);
            flow += &format!("  - {previous}\n").repeat(10);
        }
        let started = std::time::Instant::now();
        assert_eq!(parse(&block).unwrap_err().line, 5);
        assert!(parse(&flow).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // A few honest aliases still read.
        assert_eq!(
            parse("a: &x {k: v}\nb: *x\nc: [*x]").unwrap(),
            json!({"a": {"k": "v"}, "b": {"k": "v"}, "c": [{"k": "v"}]})
        );
    }

    #[test]
    fn deep_nesting_is_refused_not_a_stack_overflow() {
        assert!(parse(&format!("a: {}", "[".repeat(200_000))).is_err());
        assert!(parse(&format!("a: {}", "{a: ".repeat(200_000))).is_err());
        assert!(parse(&"- ".repeat(100_000)).is_err());
        assert!(parse(&format!("a: {}x", "&a ".repeat(100_000))).is_err());
        let mut nested = String::new();
        for depth in 0..2_000 {
            nested.push_str(&" ".repeat(depth));
            nested.push_str("k:\n");
        }
        assert!(parse(&nested).is_err());
        // Two hundred levels still read.
        let flow = format!("a: {}{}", "[".repeat(200), "]".repeat(200));
        assert!(parse(&flow).is_ok());
    }
}
