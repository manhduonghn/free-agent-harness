//! Đọc TOML tối giản cho `config/harness.toml`.
//!
//! Rust host không dùng crate ngoài nên module này chỉ hỗ trợ phần cú pháp mà
//! file cấu hình hiện tại cần: bảng `[ten.bang]`, khoá `key = value`, chuỗi,
//! bool, số và mảng (kể cả mảng nhiều dòng). Giá trị được làm phẳng theo khoá
//! dạng `verify.enabled` để phần đọc cấu hình không phải viết parser lồng nhau.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<Value>),
    /// Bảng inline `{ requests = 200, per = "hour" }`.
    Table(Table),
}

pub type Table = BTreeMap<String, Value>;

/// Đọc TOML thành bảng khoá phẳng (`section.key`).
pub fn parse(text: &str) -> Result<Table, String> {
    let mut table = Table::new();
    let mut section = String::new();
    let mut pending: Option<String> = None;

    for (number, raw) in text.lines().enumerate() {
        let line_number = number + 1;
        let line = strip_comment(raw);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(buffer) = pending.as_mut() {
            buffer.push(' ');
            buffer.push_str(line);
            if bracket_balance(buffer)? == 0 {
                let joined = pending.take().unwrap_or_default();
                parse_assignment(&joined, &section, &mut table, line_number)?;
            }
            continue;
        }

        if line.starts_with('[') {
            if line.starts_with("[[") {
                return Err(format!(
                    "dòng {line_number}: bảng lồng [[...]] chưa được hỗ trợ"
                ));
            }
            let inner = line
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'))
                .ok_or_else(|| format!("dòng {line_number}: thiếu ']' ở tên bảng"))?;
            section = inner.trim().to_string();
            if section.is_empty() {
                return Err(format!("dòng {line_number}: tên bảng rỗng"));
            }
            continue;
        }

        let (_, value_text) =
            split_key_value(line).ok_or_else(|| format!("dòng {line_number}: thiếu dấu '='"))?;
        if value_text.trim_start().starts_with('[') && bracket_balance(value_text)? > 0 {
            pending = Some(line.to_string());
            continue;
        }
        parse_assignment(line, &section, &mut table, line_number)?;
    }

    if let Some(buffer) = pending {
        return Err(format!("mảng chưa đóng: {}", clip(&buffer, 120)));
    }
    Ok(table)
}

fn parse_assignment(
    line: &str,
    section: &str,
    table: &mut Table,
    number: usize,
) -> Result<(), String> {
    let (key, value_text) =
        split_key_value(line).ok_or_else(|| format!("dòng {number}: thiếu dấu '='"))?;
    let key = key.trim();
    if key.is_empty() {
        return Err(format!("dòng {number}: khoá rỗng"));
    }
    let full_key = if section.is_empty() {
        key.to_string()
    } else {
        format!("{section}.{key}")
    };
    let value = parse_value(value_text.trim())
        .map_err(|err| format!("dòng {number}: giá trị của `{full_key}` không hợp lệ: {err}"))?;
    table.insert(full_key, value);
    Ok(())
}

/// Tách `key = value` ở dấu `=` đầu tiên ngoài chuỗi.
fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '=' => return Some((&line[..index], &line[index + 1..])),
            _ => {}
        }
    }
    None
}

fn parse_value(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("giá trị rỗng".to_string());
    }
    if text.starts_with('"') {
        return Ok(Value::Str(parse_string(text)?));
    }
    if text.starts_with('\'') {
        let inner = text
            .strip_prefix('\'')
            .and_then(|value| value.strip_suffix('\''))
            .ok_or_else(|| "chuỗi đơn chưa đóng".to_string())?;
        return Ok(Value::Str(inner.to_string()));
    }
    if text.starts_with('[') {
        let inner = text
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .ok_or_else(|| "mảng chưa đóng".to_string())?;
        let mut items = Vec::new();
        for part in split_top_level(inner, ',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            items.push(parse_value(part)?);
        }
        return Ok(Value::Arr(items));
    }
    if text.starts_with('{') {
        let inner = text
            .strip_prefix('{')
            .and_then(|value| value.strip_suffix('}'))
            .ok_or_else(|| "bảng inline chưa đóng".to_string())?;
        let mut table = Table::new();
        for part in split_top_level(inner, ',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (key, value_text) =
                split_key_value(part).ok_or_else(|| "bảng inline thiếu dấu '='".to_string())?;
            let key = key.trim();
            if key.is_empty() {
                return Err("bảng inline có khoá rỗng".to_string());
            }
            table.insert(key.to_string(), parse_value(value_text.trim())?);
        }
        return Ok(Value::Table(table));
    }
    match text {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        _ => {}
    }
    let compact = text.replace('_', "");
    if let Ok(value) = compact.parse::<i64>() {
        return Ok(Value::Int(value));
    }
    if let Ok(value) = compact.parse::<f64>() {
        return Ok(Value::Float(value));
    }
    Err(format!("không nhận diện được `{text}`"))
}

fn parse_string(text: &str) -> Result<String, String> {
    let inner = text
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .ok_or_else(|| "chuỗi chưa đóng".to_string())?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let escaped = chars
            .next()
            .ok_or_else(|| "escape ở cuối chuỗi".to_string())?;
        match escaped {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            other => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    Ok(out)
}

fn strip_comment(line: &str) -> String {
    let mut out = String::new();
    let mut in_string = false;
    let mut escaped = false;
    for ch in line.chars() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == '#' {
            break;
        }
        out.push(ch);
    }
    out
}

fn bracket_balance(text: &str) -> Result<i32, String> {
    let mut depth = 0;
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    if in_string {
        return Err("chuỗi chưa đóng".to_string());
    }
    Ok(depth)
}

fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            value if value == separator && depth == 0 => {
                parts.push(&text[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}…")
}

// -- đọc giá trị theo kiểu -------------------------------------------------

pub fn get_bool(table: &Table, key: &str, default: bool) -> bool {
    match table.get(key) {
        Some(Value::Bool(value)) => *value,
        _ => default,
    }
}

pub fn get_i64(table: &Table, key: &str, default: i64) -> i64 {
    match table.get(key) {
        Some(Value::Int(value)) => *value,
        Some(Value::Float(value)) => *value as i64,
        _ => default,
    }
}

pub fn get_f64(table: &Table, key: &str, default: f64) -> f64 {
    match table.get(key) {
        Some(Value::Float(value)) => *value,
        Some(Value::Int(value)) => *value as f64,
        _ => default,
    }
}

pub fn get_str(table: &Table, key: &str, default: &str) -> String {
    match table.get(key) {
        Some(Value::Str(value)) => value.clone(),
        _ => default.to_string(),
    }
}

#[allow(dead_code)] // Giữ API đọc bảng/mảng cho parser catalog sau này và test.
pub fn get_table<'a>(table: &'a Table, key: &str) -> Option<&'a Table> {
    match table.get(key) {
        Some(Value::Table(value)) => Some(value),
        _ => None,
    }
}

#[allow(dead_code)] // Giữ API đọc mảng cho parser catalog sau này.
pub fn get_arr<'a>(table: &'a Table, key: &str) -> Option<&'a [Value]> {
    match table.get(key) {
        Some(Value::Arr(value)) => Some(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_scalars_and_multiline_arrays() {
        let text = r#"
# cấu hình mẫu
[verify]
enabled = true
max_repair_rounds = 2        # số vòng
ratio = 0.75
command = "cargo test"       # chuỗi có #
deny = [
  "rm -rf /",
  "mkfs",
]
[tools.bash]
timeout_ms = 120000
"#;
        let table = parse(text).unwrap();
        assert_eq!(get_bool(&table, "verify.enabled", false), true);
        assert_eq!(get_i64(&table, "verify.max_repair_rounds", 0), 2);
        assert_eq!(get_f64(&table, "verify.ratio", 0.0), 0.75);
        assert_eq!(get_str(&table, "verify.command", ""), "cargo test");
        assert_eq!(
            table.get("verify.deny"),
            Some(&Value::Arr(vec![
                Value::Str("rm -rf /".to_string()),
                Value::Str("mkfs".to_string())
            ]))
        );
        assert_eq!(get_i64(&table, "tools.bash.timeout_ms", 0), 120000);
    }

    #[test]
    fn keeps_comment_markers_inside_strings() {
        let table = parse(r#"x = "a # b""#).unwrap();
        assert_eq!(get_str(&table, "x", ""), "a # b");
    }

    #[test]
    fn parses_inline_tables() {
        let table = parse(
            r#"
[providers]
rate_limit = { requests = 200, per = "hour", daily = 50 }
"#,
        )
        .unwrap();
        let rate = get_table(&table, "providers.rate_limit").unwrap();
        assert_eq!(get_i64(rate, "requests", 0), 200);
        assert_eq!(get_str(rate, "per", ""), "hour");
        assert_eq!(get_i64(rate, "daily", 0), 50);
    }

    #[test]
    fn rejects_broken_values() {
        assert!(parse("x = [1, 2").is_err());
        assert!(parse("x = \"chưa đóng").is_err());
        assert!(parse("[[providers]]\nid = \"x\"").is_err());
    }
}
