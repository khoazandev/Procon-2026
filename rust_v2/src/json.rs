use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(pairs) => pairs
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            JsonVal::Num(n) if n.is_finite() => Some(*n as i32),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonVal::Num(n) if n.is_finite() => Some(*n as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonVal::Num(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn as_obj(&self) -> Option<&[(String, JsonVal)]> {
        match self {
            JsonVal::Obj(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, JsonVal::Null)
    }
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        let stripped = src.strip_prefix('\u{FEFF}').unwrap_or(src);
        Self {
            src: stripped,
            bytes: stripped.as_bytes(),
            pos: 0,
        }
    }

    #[inline]
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn parse_value(&mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return Err(format!("unexpected EOF at byte {}", self.pos));
        }
        match self.bytes[self.pos] {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(JsonVal::Bool(true))
                } else {
                    Err(format!("invalid literal at byte {}", self.pos))
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(JsonVal::Bool(false))
                } else {
                    Err(format!("invalid literal at byte {}", self.pos))
                }
            }
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(JsonVal::Null)
                } else {
                    Err(format!("invalid literal at byte {}", self.pos))
                }
            }
            b'-' | b'0'..=b'9' => self.parse_number(),
            c => Err(format!("unexpected byte 0x{:02x} at {}", c, self.pos)),
        }
    }

    fn parse_object(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut pairs = Vec::new();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
            self.pos += 1;
            return Ok(JsonVal::Obj(pairs));
        }
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'"' {
                return Err(format!("expected string key in object at {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b':' {
                return Err(format!("expected ':' after key at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            pairs.push((key, val));
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err("unterminated object".to_string());
            }
            match self.bytes[self.pos] {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
                        return Err(format!("trailing comma in object at {}", self.pos));
                    }
                }
                b'}' => {
                    self.pos += 1;
                    break;
                }
                c => {
                    return Err(format!(
                        "expected ',' or '}}' in object, got 0x{:02x} at {}",
                        c, self.pos
                    ));
                }
            }
        }
        Ok(JsonVal::Obj(pairs))
    }

    fn parse_array(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
            self.pos += 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err("unterminated array".to_string());
            }
            match self.bytes[self.pos] {
                b',' => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
                        return Err(format!("trailing comma in array at {}", self.pos));
                    }
                }
                b']' => {
                    self.pos += 1;
                    break;
                }
                c => {
                    return Err(format!(
                        "expected ',' or ']' in array, got 0x{:02x} at {}",
                        c, self.pos
                    ));
                }
            }
        }
        Ok(JsonVal::Arr(items))
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err(format!("incomplete \\u escape at {}", self.pos));
        }
        let mut val = 0u16;
        for _ in 0..4 {
            let b = self.bytes[self.pos];
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(format!("invalid hex digit 0x{:02x} at {}", b, self.pos)),
            };
            val = (val << 4) | d;
            self.pos += 1;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        let mut chunk_start = self.pos;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                if chunk_start < self.pos {
                    out.push_str(&self.src[chunk_start..self.pos]);
                }
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(format!("unescaped control byte 0x{:02x} at {}", b, self.pos));
            }
            if b == b'\\' {
                if chunk_start < self.pos {
                    out.push_str(&self.src[chunk_start..self.pos]);
                }
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err("unterminated escape sequence".to_string());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let cp1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&cp1) {
                            if self.pos + 2 > self.bytes.len()
                                || self.bytes[self.pos] != b'\\'
                                || self.bytes[self.pos + 1] != b'u'
                            {
                                return Err(format!(
                                    "missing low surrogate after 0x{:04x} at {}",
                                    cp1, self.pos
                                ));
                            }
                            self.pos += 2;
                            let cp2 = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&cp2) {
                                return Err(format!(
                                    "invalid low surrogate 0x{:04x} at {}",
                                    cp2, self.pos
                                ));
                            }
                            let full = 0x10000
                                + (((cp1 as u32 - 0xD800) << 10) | (cp2 as u32 - 0xDC00));
                            let ch = char::from_u32(full)
                                .ok_or_else(|| format!("invalid codepoint 0x{:x}", full))?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&cp1) {
                            return Err(format!(
                                "unpaired low surrogate 0x{:04x} at {}",
                                cp1, self.pos
                            ));
                        } else {
                            let ch = char::from_u32(cp1 as u32)
                                .ok_or_else(|| format!("invalid codepoint 0x{:04x}", cp1))?;
                            out.push(ch);
                        }
                    }
                    other => {
                        return Err(format!("invalid escape \\{} at {}", other as char, self.pos));
                    }
                }
                chunk_start = self.pos;
            } else {
                self.pos += 1;
            }
        }
        Err("unterminated string".to_string())
    }

    fn parse_number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        if self.bytes[self.pos] == b'-' {
            self.pos += 1;
            if self.pos >= self.bytes.len() {
                return Err(format!("incomplete negative number at {}", start));
            }
        }
        match self.bytes[self.pos] {
            b'0' => {
                self.pos += 1;
                if self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    return Err(format!("leading zero in number at {}", start));
                }
            }
            b'1'..=b'9' => {
                self.pos += 1;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid number at {}", start)),
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                return Err(format!("missing fraction digits in number at {}", start));
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            if self.pos >= self.bytes.len() || !self.bytes[self.pos].is_ascii_digit() {
                return Err(format!("missing exponent digits in number at {}", start));
            }
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let slice = &self.src[start..self.pos];
        let n = slice
            .parse::<f64>()
            .map_err(|e| format!("failed to parse number '{}': {}", slice, e))?;
        if !n.is_finite() {
            return Err(format!("non-finite number '{}' at {}", slice, start));
        }
        Ok(JsonVal::Num(n))
    }
}

pub fn parse_json(src: &str) -> Result<JsonVal, String> {
    let mut p = Parser::new(src);
    let val = p.parse_value()?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("trailing characters at byte {}", p.pos));
    }
    Ok(val)
}

fn write_escaped_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_json(val: &JsonVal, out: &mut String) {
    match val {
        JsonVal::Null => out.push_str("null"),
        JsonVal::Bool(true) => out.push_str("true"),
        JsonVal::Bool(false) => out.push_str("false"),
        JsonVal::Num(n) => {
            if !n.is_finite() {
                out.push_str("null");
            } else if n.fract() == 0.0
                && *n >= -9_007_199_254_740_992.0
                && *n <= 9_007_199_254_740_992.0
            {
                let iv = if *n == 0.0 { 0i64 } else { *n as i64 };
                let _ = write!(out, "{}", iv);
            } else {
                let _ = write!(out, "{}", n);
            }
        }
        JsonVal::Str(s) => write_escaped_str(s, out),
        JsonVal::Arr(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        JsonVal::Obj(pairs) => {
            out.push('{');
            for (i, (k, v)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_escaped_str(k, out);
                out.push(':');
                write_json(v, out);
            }
            out.push('}');
        }
    }
}

pub fn to_json_string(val: &JsonVal) -> String {
    let mut out = String::new();
    write_json(val, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_json_primitives_escapes_unicode_and_roundtrip() {
        let raw = r#"  {
            "null_v": null,
            "t": true,
            "f": false,
            "int": -42,
            "sci": 1.25e-3,
            "esc": "quote\" slash\\ fwd\/ \b\f\n\r\t \u0041 \uD83D\uDE80 Tiếng Việt うどん",
            "arr": [0, 1, -7, {"nested": [true, false]}]
        }  "#;
        let v = parse_json(raw).expect("valid json");
        assert!(v.get("null_v").unwrap().is_null());
        assert_eq!(v.get("t").unwrap().as_bool(), Some(true));
        assert_eq!(v.get("f").unwrap().as_bool(), Some(false));
        assert_eq!(v.get("int").unwrap().as_i32(), Some(-42));
        assert!((v.get("sci").unwrap().as_f64().unwrap() - 0.00125).abs() < 1e-12);
        let s = v.get("esc").unwrap().as_str().unwrap();
        assert_eq!(
            s,
            "quote\" slash\\ fwd/ \x08\x0c\n\r\t A 🚀 Tiếng Việt うどん"
        );

        let dumped = to_json_string(&v);
        let reparsed = parse_json(&dumped).expect("roundtrip parse");
        assert_eq!(reparsed, v);
        // Integer arrays serialize cleanly without `.0`
        let int_arr = JsonVal::Arr(vec![
            JsonVal::Num(2.0),
            JsonVal::Num(-7.0),
            JsonVal::Num(0.0),
        ]);
        assert_eq!(to_json_string(&int_arr), "[2,-7,0]");
    }

    #[test]
    fn test_json_rejects_malformed_inputs() {
        assert!(parse_json("").is_err());
        assert!(parse_json("[1, 2,]").is_err());
        assert!(parse_json(r#"{"a": 1} extra"#).is_err());
        assert!(parse_json(r#"{"a": "unterminated}"#).is_err());
        assert!(parse_json(r#""\u123G""#).is_err());
    }
}
