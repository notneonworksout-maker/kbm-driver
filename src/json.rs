/// Minimal, zero-dependency JSON field extractors for flat WebSocket command objects.
/// Handles strings (with escapes), integers, and integer arrays (`[170, 85, ...]`).

pub fn get_string(json: &str, key: &str) -> Option<String> {
    let val_start = find_value_start(json, key)?;
    let rest = &json[val_start..];
    if !rest.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

pub fn get_u64(json: &str, key: &str) -> Option<u64> {
    let val_start = find_value_start(json, key)?;
    let rest = &json[val_start..];
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u64>().ok()
    }
}

pub fn get_u8_array(json: &str, key: &str) -> Option<Vec<u8>> {
    let val_start = find_value_start(json, key)?;
    let rest = &json[val_start..];
    if !rest.starts_with('[') {
        return None;
    }
    let end = rest.find(']')?;
    let inner = &rest[1..end];
    let mut out = Vec::new();
    for part in inner.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let n = trimmed.parse::<u16>().ok()?;
        out.push((n & 0xFF) as u8);
    }
    Some(out)
}

fn find_value_start(json: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{}\"", key);
    let mut search_from = 0usize;
    while let Some(pos) = json[search_from..].find(&needle) {
        let after_key = search_from + pos + needle.len();
        let rest = &json[after_key..];
        let trimmed_len = rest.len() - rest.trim_start().len();
        let after_ws = after_key + trimmed_len;
        if json[after_ws..].starts_with(':') {
            let after_colon = after_ws + 1;
            let val_rest = &json[after_colon..];
            let val_ws = val_rest.len() - val_rest.trim_start().len();
            return Some(after_colon + val_ws);
        }
        search_from = after_key;
    }
    None
}
