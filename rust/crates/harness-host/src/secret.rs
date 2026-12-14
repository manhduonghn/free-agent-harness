//! Regex tối giản (thuần std) cho `[secrets].patterns`.
//!
//! Không kéo theo crate `regex`; chỉ hỗ trợ tập cú pháp đủ dùng cho việc
//! nhận diện secret:
//! - literal, `.`, `^`, `$`
//! - lớp ký tự `[A-Za-z0-9_-]`, phủ định `[^...]`
//! - escape `\s \S \d \D \w \W \n \t \r` và escape ký tự
//! - nhóm `(...)`, alternation `|`
//! - lượng từ `? * + {n} {n,} {n,m}`
//! - cờ không phân biệt hoa/thường `(?i)` ở đầu pattern
//!
//! Mọi pattern không parse được sẽ bị bỏ qua và được `invalid_patterns()`
//! báo cho `harness doctor`, tránh cảm giác an toàn giả.

use std::sync::OnceLock;

use crate::toml_lite;

#[derive(Debug, Clone)]
pub struct Regex {
    root: Node,
    case_insensitive: bool,
}

#[derive(Debug, Clone)]
enum Node {
    Alternation(Vec<Node>),
    Sequence(Vec<Piece>),
}

#[derive(Debug, Clone)]
struct Piece {
    atom: Atom,
    min: usize,
    max: Option<usize>,
}

#[derive(Debug, Clone)]
enum Atom {
    Literal(char),
    Any,
    Start,
    End,
    Class(CharClass),
    Group(Box<Node>),
}

#[derive(Debug, Clone)]
struct CharClass {
    negated: bool,
    items: Vec<ClassItem>,
}

#[derive(Debug, Clone)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn eat(&mut self, wanted: char) -> bool {
        if self.peek() == Some(wanted) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_alternation(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.parse_sequence()?];
        while self.eat('|') {
            branches.push(self.parse_sequence()?);
        }
        Ok(if branches.len() == 1 {
            branches.remove(0)
        } else {
            Node::Alternation(branches)
        })
    }

    fn parse_sequence(&mut self) -> Result<Node, String> {
        let mut pieces = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            let atom = self.parse_atom()?;
            pieces.push(self.parse_quantifier(atom)?);
        }
        Ok(Node::Sequence(pieces))
    }

    fn parse_atom(&mut self) -> Result<Atom, String> {
        let Some(ch) = self.bump() else {
            return Err("pattern kết thúc bất thường".to_string());
        };
        match ch {
            '.' => Ok(Atom::Any),
            '^' => Ok(Atom::Start),
            '$' => Ok(Atom::End),
            '(' => {
                // Hỗ trợ nhóm không bắt: (?:...)
                if self.peek() == Some('?') {
                    self.pos += 1;
                    if self.eat(':') {
                        // ok
                    } else {
                        return Err("chỉ hỗ trợ nhóm (?:...)".to_string());
                    }
                }
                let inner = self.parse_alternation()?;
                if !self.eat(')') {
                    return Err("thiếu `)`".to_string());
                }
                Ok(Atom::Group(Box::new(inner)))
            }
            '[' => self.parse_class(),
            '\\' => Ok(self.parse_escape()?),
            '*' | '+' | '?' => Err(format!("lượng từ `{ch}` không có ký tự trước")),
            _ => Ok(Atom::Literal(ch)),
        }
    }

    fn parse_escape(&mut self) -> Result<Atom, String> {
        let Some(escaped) = self.bump() else {
            return Err("escape ở cuối pattern".to_string());
        };
        Ok(match escaped {
            's' => Atom::Class(CharClass {
                negated: false,
                items: vec![ClassItem::Space],
            }),
            'S' => Atom::Class(CharClass {
                negated: false,
                items: vec![ClassItem::NotSpace],
            }),
            'd' => Atom::Class(CharClass {
                negated: false,
                items: vec![ClassItem::Digit],
            }),
            'D' => Atom::Class(CharClass {
                negated: false,
                items: vec![ClassItem::NotDigit],
            }),
            'w' => Atom::Class(CharClass {
                negated: false,
                items: vec![ClassItem::Word],
            }),
            'W' => Atom::Class(CharClass {
                negated: false,
                items: vec![ClassItem::NotWord],
            }),
            'n' => Atom::Literal('\n'),
            't' => Atom::Literal('\t'),
            'r' => Atom::Literal('\r'),
            other => Atom::Literal(other),
        })
    }

    fn parse_class(&mut self) -> Result<Atom, String> {
        let negated = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let Some(ch) = self.peek() else {
                return Err("thiếu `]`".to_string());
            };
            if ch == ']' && !first {
                self.pos += 1;
                break;
            }
            first = false;
            let item = if ch == '\\' {
                self.pos += 1;
                match self.parse_escape()? {
                    Atom::Literal(value) => ClassItem::Char(value),
                    Atom::Class(class) => {
                        items.extend(class.items);
                        continue;
                    }
                    _ => return Err("escape không hợp lệ trong lớp ký tự".to_string()),
                }
            } else {
                self.pos += 1;
                let start = ch;
                if self.peek() == Some('-')
                    && self.chars.get(self.pos + 1).copied() != Some(']')
                {
                    self.pos += 1;
                    let Some(end) = self.bump() else {
                        return Err("range thiếu ký tự cuối".to_string());
                    };
                    if end < start {
                        return Err(format!("range không hợp lệ {start}-{end}"));
                    }
                    items.push(ClassItem::Range(start, end));
                    continue;
                }
                ClassItem::Char(ch)
            };
            items.push(item);
        }
        if items.is_empty() {
            return Err("lớp ký tự rỗng".to_string());
        }
        Ok(Atom::Class(CharClass { negated, items }))
    }

    fn parse_quantifier(&mut self, atom: Atom) -> Result<Piece, String> {
        let Some(ch) = self.peek() else {
            return Ok(Piece {
                atom,
                min: 1,
                max: Some(1),
            });
        };
        let (min, max) = match ch {
            '*' => {
                self.pos += 1;
                (0, None)
            }
            '+' => {
                self.pos += 1;
                (1, None)
            }
            '?' => {
                self.pos += 1;
                (0, Some(1))
            }
            '{' => {
                let saved = self.pos;
                self.pos += 1;
                let Some(min) = self.parse_number() else {
                    self.pos = saved;
                    return Ok(Piece {
                        atom,
                        min: 1,
                        max: Some(1),
                    });
                };
                let max = if self.eat(',') {
                    self.parse_number()
                } else {
                    Some(min)
                };
                if !self.eat('}') {
                    self.pos = saved;
                    return Ok(Piece {
                        atom,
                        min: 1,
                        max: Some(1),
                    });
                }
                (min, max)
            }
            _ => {
                return Ok(Piece {
                    atom,
                    min: 1,
                    max: Some(1),
                })
            }
        };
        if let Some(max) = max {
            if max < min {
                return Err(format!("lượng từ {{{min},{max}}} không hợp lệ"));
            }
        }
        Ok(Piece { atom, min, max })
    }

    fn parse_number(&mut self) -> Option<usize> {
        let start = self.pos;
        while matches!(self.peek(), Some(ch) if ch.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        self.chars[start..self.pos]
            .iter()
            .collect::<String>()
            .parse()
            .ok()
    }
}

impl Regex {
    pub fn parse(pattern: &str) -> Result<Self, String> {
        let mut pattern = pattern.trim();
        if pattern.is_empty() {
            return Err("pattern rỗng".to_string());
        }
        let mut case_insensitive = false;
        if let Some(rest) = pattern.strip_prefix("(?i)") {
            case_insensitive = true;
            pattern = rest;
        }
        let mut parser = Parser {
            chars: pattern.chars().collect(),
            pos: 0,
        };
        let root = parser.parse_alternation()?;
        if parser.pos != parser.chars.len() {
            return Err(format!("ký tự thừa ở vị trí {}", parser.pos));
        }
        Ok(Self {
            root,
            case_insensitive,
        })
    }

    /// Trả về các khoảng (theo chỉ số ký tự) khớp pattern, greedy, không chồng.
    pub fn find(&self, text: &str) -> Vec<(usize, usize)> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut start = 0usize;
        while start <= chars.len() {
            let mut steps = 0usize;
            let ends = node_ends(&self.root, &chars, start, self.case_insensitive, &mut steps);
            let Some(end) = ends.into_iter().filter(|end| *end > start).max() else {
                start += 1;
                continue;
            };
            out.push((start, end));
            start = end;
        }
        out
    }
}

fn node_ends(
    node: &Node,
    text: &[char],
    start: usize,
    ci: bool,
    steps: &mut usize,
) -> Vec<usize> {
    *steps += 1;
    if *steps > 200_000 {
        return Vec::new();
    }
    match node {
        Node::Alternation(branches) => {
            let mut out = Vec::new();
            for branch in branches {
                out.extend(node_ends(branch, text, start, ci, steps));
            }
            out.sort_unstable();
            out.dedup();
            out
        }
        Node::Sequence(pieces) => {
            let mut positions = vec![start];
            for piece in pieces {
                let mut next = Vec::new();
                for position in &positions {
                    next.extend(piece_ends(piece, text, *position, ci, steps));
                }
                next.sort_unstable();
                next.dedup();
                positions = next;
                if positions.is_empty() {
                    break;
                }
            }
            positions
        }
    }
}

fn piece_ends(
    piece: &Piece,
    text: &[char],
    start: usize,
    ci: bool,
    steps: &mut usize,
) -> Vec<usize> {
    let max = piece.max.unwrap_or(text.len().saturating_add(1));
    let mut frontier = vec![start];
    let mut reached = vec![start];
    let mut layer = 0usize;
    let mut out = if piece.min == 0 { vec![start] } else { Vec::new() };
    while layer < max && !frontier.is_empty() {
        let mut next = Vec::new();
        for position in &frontier {
            next.extend(atom_ends(&piece.atom, text, *position, ci, steps));
        }
        next.sort_unstable();
        next.dedup();
        // Tránh vòng lặp vô hạn với atom khớp rỗng.
        next.retain(|position| !reached.contains(position));
        if next.is_empty() {
            break;
        }
        layer += 1;
        for position in &next {
            reached.push(*position);
            if layer >= piece.min {
                out.push(*position);
            }
        }
        frontier = next;
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn atom_ends(atom: &Atom, text: &[char], start: usize, ci: bool, steps: &mut usize) -> Vec<usize> {
    *steps += 1;
    if *steps > 200_000 {
        return Vec::new();
    }
    match atom {
        Atom::Literal(wanted) => match text.get(start) {
            Some(ch) if char_eq(*ch, *wanted, ci) => vec![start + 1],
            _ => Vec::new(),
        },
        Atom::Any => match text.get(start) {
            Some(ch) if *ch != '\n' => vec![start + 1],
            _ => Vec::new(),
        },
        Atom::Start => {
            if start == 0 {
                vec![start]
            } else {
                Vec::new()
            }
        }
        Atom::End => {
            if start == text.len() {
                vec![start]
            } else {
                Vec::new()
            }
        }
        Atom::Class(class) => match text.get(start) {
            Some(ch) if class_matches(class, *ch, ci) => vec![start + 1],
            _ => Vec::new(),
        },
        Atom::Group(node) => node_ends(node, text, start, ci, steps),
    }
}

fn char_eq(actual: char, wanted: char, ci: bool) -> bool {
    if actual == wanted {
        return true;
    }
    if !ci {
        return false;
    }
    actual.to_lowercase().eq(wanted.to_lowercase())
}

fn class_matches(class: &CharClass, ch: char, ci: bool) -> bool {
    let matched = class.items.iter().any(|item| match item {
        ClassItem::Char(wanted) => char_eq(ch, *wanted, ci),
        ClassItem::Range(start, end) => {
            (*start..=*end).contains(&ch)
                || (ci
                    && (ch.is_ascii_alphabetic()
                        && ((*start..=*end).contains(&ch.to_ascii_lowercase())
                            || (*start..=*end).contains(&ch.to_ascii_uppercase()))))
        }
        ClassItem::Digit => ch.is_ascii_digit(),
        ClassItem::NotDigit => !ch.is_ascii_digit(),
        ClassItem::Word => ch.is_alphanumeric() || ch == '_',
        ClassItem::NotWord => !(ch.is_alphanumeric() || ch == '_'),
        ClassItem::Space => ch.is_whitespace(),
        ClassItem::NotSpace => !ch.is_whitespace(),
    });
    matched != class.negated
}

fn configured_patterns() -> &'static [String] {
    static PATTERNS: OnceLock<Vec<String>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let table = crate::config::load_harness_table();
        let Some(items) = toml_lite::get_arr(&table, "secrets.patterns") else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| match item {
                toml_lite::Value::Str(value) => Some(value.clone()),
                _ => None,
            })
            .collect()
    })
}

fn compiled_patterns() -> &'static [Regex] {
    static COMPILED: OnceLock<Vec<Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        configured_patterns()
            .iter()
            .filter_map(|pattern| Regex::parse(pattern).ok())
            .collect()
    })
}

/// Các pattern trong config không parse được (để `harness doctor` cảnh báo).
pub fn invalid_patterns() -> Vec<String> {
    configured_patterns()
        .iter()
        .filter(|pattern| Regex::parse(pattern).is_err())
        .cloned()
        .collect()
}

/// Redact thêm theo `[secrets].patterns`; trả về (text, số match).
pub fn redact_custom(text: &str) -> (String, usize) {
    let mut current = text.to_string();
    let mut total = 0usize;
    for regex in compiled_patterns() {
        let markers = marker_ranges(&current);
        let matches: Vec<(usize, usize)> = regex
            .find(&current)
            .into_iter()
            .filter(|(start, end)| {
                !markers
                    .iter()
                    .any(|(marker_start, marker_end)| start < marker_end && end > marker_start)
                    && !is_reference_match(&current, *start, *end)
            })
            .collect();
        if matches.is_empty() {
            continue;
        }
        let chars: Vec<char> = current.chars().collect();
        let mut out = String::with_capacity(current.len());
        let mut cursor = 0usize;
        for (start, end) in matches {
            out.extend(chars[cursor..start].iter());
            out.push_str("[REDACTED:custom]");
            cursor = end;
            total += 1;
        }
        out.extend(chars[cursor..].iter());
        current = out;
    }
    (current, total)
}

/// `key: ${{ secrets.X }}`, `key=${VAR}`, `key: <placeholder>` là tham chiếu,
/// không phải secret thật. Che chúng sẽ phá file cấu hình (ví dụ
/// `GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}` trong workflow YAML) và khiến
/// model chép lại nhãn `[REDACTED:custom]` vào file.
fn is_reference_match(text: &str, start: usize, end: usize) -> bool {
    let slice: String = text
        .chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect();
    let value = slice.rsplit([':', '=']).next().unwrap_or("").trim();
    let value = value.trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`');
    // Biểu thức code (gọi hàm, truy cập mảng...) không phải literal secret.
    // Che chúng làm nội dung file đọc được bị sai, khiến `edit` không khớp.
    value.contains('(')
        || value.contains(')')
        || value.contains('[')
        || value.contains(']')
        || value.ends_with(';')
        || value.starts_with("localStorage.")
        || value.starts_with("sessionStorage.")
        || value.starts_with("process.env")
        || value.starts_with("os.environ")
        || value.starts_with("std::env")
        || value.starts_with("env.")
        || value.starts_with("config.")
        || value.starts_with("state.")
        || value.starts_with("self.")
        || value.starts_with('$')
        || value.starts_with("{{")
        || value.starts_with('<')
        || value.starts_with("%(")
        || value.contains("[REDACTED")
}

/// Khoảng của các nhãn `[REDACTED:...]` để không redact chồng lên nhãn cũ.
fn marker_ranges(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    const MARKER: &[char] = &['[', 'R', 'E', 'D', 'A', 'C', 'T', 'E', 'D', ':'];
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '[' && chars[index..].starts_with(MARKER) {
            if let Some(offset) = chars[index..].iter().position(|ch| *ch == ']') {
                out.push((index, index + offset + 1));
                index += offset + 1;
                continue;
            }
        }
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_patterns() {
        for pattern in [
            "sk-[A-Za-z0-9]{20,}",
            "ghp_[A-Za-z0-9]{36}",
            "AKIA[0-9A-Z]{16}",
            "-----BEGIN (RSA|OPENSSH|EC) PRIVATE KEY-----",
            r"(?i)(api[_-]?key|token|secret|password)\s*[:=]\s*\S+",
        ] {
            assert!(Regex::parse(pattern).is_ok(), "{pattern}");
        }
    }

    #[test]
    fn finds_tokens_and_assignments() {
        let token = Regex::parse("sk-[A-Za-z0-9]{20,}").unwrap();
        let text = "key sk-abcdefghijklmnopqrstuvwxyz end";
        let found = token.find(text);
        assert_eq!(found.len(), 1, "{found:?}");
        let chars: Vec<char> = text.chars().collect();
        let matched: String = chars[found[0].0..found[0].1].iter().collect();
        assert_eq!(matched, "sk-abcdefghijklmnopqrstuvwxyz");

        let assignment =
            Regex::parse(r"(?i)(api[_-]?key|token|secret|password)\s*[:=]\s*\S+").unwrap();
        assert_eq!(assignment.find("API_KEY = supersecret").len(), 1);
    }

    #[test]
    fn finds_group_alternation() {
        let key = Regex::parse("-----BEGIN (RSA|OPENSSH|EC) PRIVATE KEY-----").unwrap();
        assert_eq!(key.find("x -----BEGIN OPENSSH PRIVATE KEY----- y").len(), 1);
    }

    #[test]
    fn custom_redaction_marks_matches() {
        let text = "sk-abcdefghijklmnopqrstuvwxyz";
        let (out, count) = redact_custom(text);
        // Config mặc định có pattern sk-... nên phải redact ít nhất một lần.
        assert!(count >= 1, "{out}");
        assert!(!out.contains("sk-abcdefghij"), "{out}");
    }

    #[test]
    fn reference_matches_are_not_custom_redacted() {
        for text in [
            "GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}",
            "db_password=${DB_PASS}",
        ] {
            let len = text.chars().count();
            assert!(is_reference_match(text, 0, len), "{text}");
        }
        let literal = "api_key=supersecretvalue";
        assert!(!is_reference_match(
            literal,
            0,
            literal.chars().count()
        ));
    }

    #[test]
    fn rejects_unsupported_construct() {
        assert!(Regex::parse("(?!x)").is_err());
        assert!(Regex::parse("a{3,2}").is_err());
    }
}
