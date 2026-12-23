//! JSON (RFC 8259) read and written, for the version 1 form of a patch bank
//! (docs/sidpatch.md). No dependencies.
//!
//! A number is kept as it was spelled and never goes through floating point:
//! [Number::integer] decides from the digits and the exponent whether the spelling is
//! an integer, as "Numbers" in the spec requires ("2.0" and "20e-1" are 2,
//! "2.0000000000000001" is not an integer).
//!
//! An object keeps its members in the order of the text, and all of them: of two with
//! one key, [Value::get] returns the last, which is the spec's rule.

use std::fmt;

/// How deep arrays and objects may nest. The spec asks a reader for at least 16; the
/// limit keeps a hostile file from exhausting the stack.
pub const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Value>),
    /// The members in the order of the text, a repeated key included.
    Object(Vec<(String, Value)>),
}

/// A number as its text spells it, checked against the JSON grammar.
#[derive(Clone, Debug, PartialEq)]
pub struct Number(String);

/// Where a text stops being JSON, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    /// Line of the text, the first being 1.
    pub line: usize,
    /// Byte within the line, the first being 1.
    pub column: usize,
    pub what: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}: {}", self.line, self.column, self.what)
    }
}

impl Number {
    /// The spelling, as it was read.
    pub fn text(&self) -> &str {
        &self.0
    }

    /// The value, if the spelling is an integer that an i64 holds: decided exactly from
    /// the digits and the exponent.
    pub fn integer(&self) -> Option<i64> {
        let text = self.0.as_str();
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (mantissa, exponent) = match text.find(['e', 'E']) {
            Some(at) => (&text[..at], &text[at + 1..]),
            None => (text, ""),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        // The value is the digits times ten to the power.
        let mut digits: Vec<u8> = whole.bytes().chain(fraction.bytes()).skip_while(|&digit| digit == b'0').collect();
        if digits.is_empty() {
            return Some(0);
        }
        // An exponent too long for an i64 is far past anything the digits can make up for.
        let (exponent_negative, exponent_digits) = match exponent.as_bytes().first() {
            Some(b'-') => (true, &exponent[1..]),
            Some(b'+') => (false, &exponent[1..]),
            _ => (false, exponent),
        };
        let size = if exponent_digits.is_empty() { 0 } else { exponent_digits.parse::<i64>().unwrap_or(i64::MAX / 2) };
        let power = (if exponent_negative { -size } else { size }).saturating_sub(fraction.len() as i64);
        if power < 0 {
            // So many digits are behind the point: an integer only if they are zeros.
            let behind = power.unsigned_abs();
            if behind >= digits.len() as u64 {
                return None;
            }
            let behind = behind as usize;
            if digits[digits.len() - behind..].iter().any(|&digit| digit != b'0') {
                return None;
            }
            digits.truncate(digits.len() - behind);
        } else {
            // An i64 has 19 digits at most.
            if power > 19 || digits.len() + power as usize > 19 {
                return None;
            }
            digits.resize(digits.len() + power as usize, b'0');
        }
        let mut value: i128 = 0;
        for digit in digits {
            value = value * 10 + (digit - b'0') as i128;
        }
        i64::try_from(if negative { -value } else { value }).ok()
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Value::Number(Number(value.to_string()))
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Value::String(value.to_string())
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Value::Bool(value)
    }
}

impl Value {
    /// The member of an object with this key: the last, if the key is there twice.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(members) => members.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// The value of a number that is an integer ([Number::integer]).
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Number(number) => number.integer(),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The members of an object, in the order of the text.
    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(members) => Some(members),
            _ => None,
        }
    }
}

/// A string as JSON spells it, quotes included. Only what must be escaped is.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The value as JSON on one line: ", " between items and ": " after a key.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("null"),
            Value::Bool(value) => write!(f, "{value}"),
            Value::Number(number) => f.write_str(&number.0),
            Value::String(text) => f.write_str(&quote(text)),
            Value::Array(items) => {
                f.write_str("[")?;
                for (at, item) in items.iter().enumerate() {
                    if at > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Value::Object(members) => {
                f.write_str("{")?;
                for (at, (key, value)) in members.iter().enumerate() {
                    if at > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}: {value}", quote(key))?;
                }
                f.write_str("}")
            }
        }
    }
}

/// Read one JSON value, which must be all of the text but for whitespace around it.
pub fn parse(text: &str) -> Result<Value, Error> {
    let mut reader = Reader { bytes: text.as_bytes(), text, at: 0 };
    reader.space();
    let value = reader.value(0)?;
    reader.space();
    if reader.at < reader.bytes.len() {
        return Err(reader.error("something after the end of the value"));
    }
    Ok(value)
}

/// [parse] for a file's bytes: they must be UTF-8, with no byte order mark.
pub fn parse_bytes(bytes: &[u8]) -> Result<Value, Error> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Err(Error { line: 1, column: 1, what: "a byte order mark".to_string() });
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => parse(text),
        Err(e) => {
            let reader = Reader { bytes, text: "", at: e.valid_up_to() };
            Err(reader.error("not UTF-8"))
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn error(&self, what: &str) -> Error {
        let before = &self.bytes[..self.at.min(self.bytes.len())];
        let line = 1 + before.iter().filter(|&&byte| byte == b'\n').count();
        let column = 1 + before.iter().rev().take_while(|&&byte| byte != b'\n').count();
        Error { line, column, what: what.to_string() }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Result<Value, Error> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(self.error("not a value"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        match self.peek() {
            None => Err(self.error("the text ends where a value should be")),
            Some(b'n') => self.word("null", Value::Null),
            Some(b't') => self.word("true", Value::Bool(true)),
            Some(b'f') => self.word("false", Value::Bool(false)),
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b'[') => {
                if depth >= MAX_DEPTH {
                    return Err(self.error("nested too deep"));
                }
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.peek() == Some(b']') {
                    self.at += 1;
                    return Ok(Value::Array(items));
                }
                loop {
                    self.space();
                    items.push(self.value(depth + 1)?);
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(Value::Array(items));
                        }
                        _ => return Err(self.error("an array needs , or ] here")),
                    }
                }
            }
            Some(b'{') => {
                if depth >= MAX_DEPTH {
                    return Err(self.error("nested too deep"));
                }
                self.at += 1;
                let mut members = Vec::new();
                self.space();
                if self.peek() == Some(b'}') {
                    self.at += 1;
                    return Ok(Value::Object(members));
                }
                loop {
                    self.space();
                    if self.peek() != Some(b'"') {
                        return Err(self.error("an object needs a key in quotes here"));
                    }
                    let key = self.string()?;
                    self.space();
                    if self.peek() != Some(b':') {
                        return Err(self.error("a key needs : after it"));
                    }
                    self.at += 1;
                    self.space();
                    members.push((key, self.value(depth + 1)?));
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(Value::Object(members));
                        }
                        _ => return Err(self.error("an object needs , or } here")),
                    }
                }
            }
            Some(_) => Err(self.error("not a value")),
        }
    }

    fn digits(&mut self) -> usize {
        let from = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - from
    }

    fn number(&mut self) -> Result<Value, Error> {
        let from = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.error("a number needs a digit here")),
        }
        if matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err(self.error("a number does not start with 0"));
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(self.error("a number needs a digit after the point"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(self.error("a number needs a digit in its exponent"));
            }
        }
        // Digits, signs, a point and an e: one byte each.
        Ok(Value::Number(Number(self.text[from..self.at].to_string())))
    }

    /// Four hex digits at the reader's place.
    fn hex4(&mut self) -> Result<u32, Error> {
        let digits = self.bytes.get(self.at..self.at + 4).filter(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        let Some(digits) = digits else {
            return Err(self.error("a character escape needs four hex digits"));
        };
        self.at += 4;
        Ok(digits.iter().fold(0, |value, &digit| value * 16 + (digit as char).to_digit(16).unwrap_or(0)))
    }

    fn string(&mut self) -> Result<String, Error> {
        self.at += 1; // the opening quote
        let mut out = String::new();
        loop {
            // Up to the next byte that needs a look: a run of the text as it is. The
            // three are ASCII, so the run ends between characters.
            let from = self.at;
            while !matches!(self.peek(), None | Some(b'"' | b'\\' | 0..=0x1F)) {
                self.at += 1;
            }
            out.push_str(&self.text[from..self.at]);
            match self.peek() {
                None => return Err(self.error("the text ends inside a string")),
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    let escape = self.peek();
                    self.at += 1;
                    match escape {
                        Some(b'"') => out.push('"'),
                        Some(b'\\') => out.push('\\'),
                        Some(b'/') => out.push('/'),
                        Some(b'b') => out.push('\x08'),
                        Some(b'f') => out.push('\x0C'),
                        Some(b'n') => out.push('\n'),
                        Some(b'r') => out.push('\r'),
                        Some(b't') => out.push('\t'),
                        Some(b'u') => {
                            let first = self.hex4()?;
                            let code = match first {
                                0xD800..=0xDBFF => {
                                    // The first half of a pair: the second must follow.
                                    if self.bytes.get(self.at..self.at + 2) != Some(&b"\\u"[..]) {
                                        return Err(self.error("half of a surrogate pair"));
                                    }
                                    self.at += 2;
                                    let second = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&second) {
                                        return Err(self.error("half of a surrogate pair"));
                                    }
                                    0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                                }
                                0xDC00..=0xDFFF => return Err(self.error("half of a surrogate pair")),
                                code => code,
                            };
                            match char::from_u32(code) {
                                Some(c) => out.push(c),
                                None => return Err(self.error("not a character")),
                            }
                        }
                        _ => {
                            self.at -= 1;
                            return Err(self.error("no such escape"));
                        }
                    }
                }
                Some(_) => return Err(self.error("a control character in a string")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn integer(text: &str) -> Option<i64> {
        match parse(text) {
            Ok(Value::Number(number)) => number.integer(),
            other => panic!("{text}: {other:?}"),
        }
    }

    // "Numbers" in docs/sidpatch.md: every spelling of an integer is that integer, and
    // nothing else is one.
    #[test]
    fn an_integer_is_decided_from_its_digits() {
        for (text, value) in [("2", 2), ("2.0", 2), ("2e0", 2), ("20e-1", 2), ("-0", 0), ("0.0e5", 0), ("-12", -12), ("1E3", 1000), ("1e+3", 1000), ("0.002e3", 2), ("200.00e-2", 2), ("0e999999999999999999999", 0), ("9223372036854775807", i64::MAX), ("-9223372036854775808", i64::MIN), ("922337203685477580.7e1", i64::MAX)] {
            assert_eq!(integer(text), Some(value), "{text}");
        }
        for text in ["2.5", "1e-3", "2.0000000000000001", "9223372036854775808", "-9223372036854775809", "1e19", "1e999999999999999999999", "1e-999999999999999999999", "0.1", "25e-1"] {
            assert_eq!(integer(text), None, "{text}");
        }
        // The one a floating-point reader gets wrong: it is 2 there.
        assert_eq!("2.0000000000000001".parse::<f64>().unwrap(), 2.0);
    }

    #[test]
    fn values_are_read() {
        let value = parse(" {\"a\": [1, true, false, null, \"x\"], \"b\": {}, \"c\": []}\r\n").unwrap();
        let a = value.get("a").and_then(Value::as_array).unwrap();
        assert_eq!(a.len(), 5);
        assert_eq!(a[0].as_i64(), Some(1));
        assert_eq!(a[1].as_bool(), Some(true));
        assert_eq!(a[3], Value::Null);
        assert_eq!(a[4].as_str(), Some("x"));
        assert_eq!(value.get("b"), Some(&Value::Object(Vec::new())));
        assert_eq!(value.get("c"), Some(&Value::Array(Vec::new())));
        assert_eq!(value.get("d"), None);
        assert_eq!(value.as_object().map(<[(String, Value)]>::len), Some(3));
    }

    #[test]
    fn of_two_equal_keys_the_last_counts() {
        let value = parse("{\"a\": 1, \"b\": 2, \"a\": 3}").unwrap();
        assert_eq!(value.get("a").and_then(Value::as_i64), Some(3));
        assert_eq!(value.as_object().unwrap().len(), 3);
    }

    #[test]
    fn strings_are_read_with_their_escapes() {
        let text = parse(r#""a\"b\\c\/d\b\f\n\r\t\u00e5\u00C5\ud83c\udfb5 å🎵""#).unwrap();
        assert_eq!(text.as_str(), Some("a\"b\\c/d\x08\x0C\n\r\tåÅ🎵 å🎵"));
        for bad in [r#""\ud83c""#, r#""\ud83c\u0041""#, r#""\udfb5""#, r#""\x""#, r#""\u12""#, r#""\u12G4""#, "\"a\nb\"", "\"open"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_is_not_json_is_refused_with_its_place() {
        for bad in ["", " ", "[1,]", "[1 2]", "{\"a\" 1}", "{a: 1}", "{\"a\": 1,}", "01", "1.", ".5", "-", "1e", "+1", "nul", "True", "[1] 2", "'a'", "[", "{\"a\":", "NaN", "0x10"] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        let error = parse("{\n  \"a\": [1,\n  x]\n}").unwrap_err();
        assert_eq!((error.line, error.column), (3, 3));
        assert_eq!(error.to_string(), "line 3, column 3: not a value");
    }

    #[test]
    fn nesting_has_a_limit_past_what_the_spec_asks() {
        assert!(MAX_DEPTH >= 16);
        let deep = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
        assert!(parse(&deep(MAX_DEPTH)).is_ok());
        assert!(parse(&deep(MAX_DEPTH + 1)).is_err());
        // Far past it: refused, not a stack overflow.
        assert!(parse(&"[".repeat(1_000_000)).is_err());
    }

    #[test]
    fn bytes_must_be_utf8_without_a_mark() {
        assert!(parse_bytes(b"[1]").is_ok());
        assert!(parse_bytes(b"\xEF\xBB\xBF[1]").is_err());
        let error = parse_bytes(b"[\n\"\xFF\"]").unwrap_err();
        assert_eq!((error.line, error.column, error.what.as_str()), (2, 2, "not UTF-8"));
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let value = Value::Object(vec![
            ("sidpatch".to_string(), Value::from(1)),
            ("name".to_string(), Value::from("a \"b\" \\ \n \x01 å🎵")),
            ("steps".to_string(), Value::Array(vec![Value::from(-1200), Value::Object(vec![("offset".to_string(), Value::from(12))])])),
            ("on".to_string(), Value::from(true)),
            ("none".to_string(), Value::Null),
        ]);
        let text = value.to_string();
        assert_eq!(text, "{\"sidpatch\": 1, \"name\": \"a \\\"b\\\" \\\\ \\n \\u0001 å🎵\", \"steps\": [-1200, {\"offset\": 12}], \"on\": true, \"none\": null}");
        assert_eq!(parse(&text).unwrap(), value);
        // A number is written as it was read.
        assert_eq!(parse("[2.0, 1e3]").unwrap().to_string(), "[2.0, 1e3]");
    }
}
