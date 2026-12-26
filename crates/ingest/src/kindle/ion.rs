//! Amazon Ion 1.0, binary: just enough to read KFX. Values keep symbol ids as numbers; the
//! KFX reader names the book's own symbols from its symbol table.
//!
//! Written from the Ion 1.0 binary encoding as Amazon publishes it (amazon-ion.github.io).

/// An Ion value. Symbols stay ids; annotations wrap the value they annotate.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// A decimal as text (`1.5`), as KFX uses it for lengths.
    Decimal(String),
    Timestamp,
    Symbol(u32),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Struct(Vec<(u32, Value)>),
    Annotated(Vec<u32>, Box<Value>),
}

/// The binary version marker each Ion stream starts with.
pub(crate) const BVM: [u8; 4] = [0xE0, 0x01, 0x00, 0xEA];

const MAX_DEPTH: u32 = 64;

impl Value {
    /// The value under any annotations.
    pub(crate) fn bare(&self) -> &Value {
        match self {
            Value::Annotated(_, inner) => inner.bare(),
            other => other,
        }
    }

    /// A struct's field.
    pub(crate) fn get(&self, field: u32) -> Option<&Value> {
        match self.bare() {
            Value::Struct(fields) => fields
                .iter()
                .find(|(f, _)| *f == field)
                .map(|(_, v)| v.bare()),
            _ => None,
        }
    }

    pub(crate) fn list(&self) -> &[Value] {
        match self.bare() {
            Value::List(items) => items,
            _ => &[],
        }
    }

    pub(crate) fn int(&self) -> Option<i64> {
        match self.bare() {
            Value::Int(n) => Some(*n),
            Value::Float(f) => Some(*f as i64),
            Value::Decimal(d) => d.parse::<f64>().ok().map(|f| f as i64),
            _ => None,
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self.bare() {
            Value::Int(n) => Some(*n as f64),
            Value::Float(f) => Some(*f),
            Value::Decimal(d) => d.parse().ok(),
            _ => None,
        }
    }

    pub(crate) fn symbol(&self) -> Option<u32> {
        match self.bare() {
            Value::Symbol(id) => Some(*id),
            _ => None,
        }
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match self.bare() {
            Value::String(text) => Some(text),
            _ => None,
        }
    }
}

/// Every top-level value in a stream, version markers passed over.
pub(crate) fn read_all(bytes: &[u8]) -> Vec<Value> {
    let mut reader = Reader { bytes, at: 0 };
    let mut out = Vec::new();
    while reader.at < bytes.len() {
        if bytes[reader.at..].starts_with(&BVM) {
            reader.at += 4;
            continue;
        }
        match reader.value(0) {
            Some(Some(value)) => out.push(value),
            Some(None) => {}
            None => break,
        }
    }
    out
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn var_uint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for _ in 0..10 {
            let byte = self.byte()?;
            value = (value << 7) | (byte & 0x7F) as u64;
            if byte & 0x80 != 0 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, length: usize) -> Option<&[u8]> {
        let end = self.at.checked_add(length)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    /// One value: `None` at damage, `Some(None)` for padding.
    fn value(&mut self, depth: u32) -> Option<Option<Value>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let descriptor = self.byte()?;
        let (kind, low) = (descriptor >> 4, descriptor & 0x0F);
        if low == 15 {
            return Some(Some(if kind == 1 {
                Value::Bool(false)
            } else {
                Value::Null
            }));
        }
        if kind == 1 {
            return Some(Some(Value::Bool(low == 1)));
        }
        // A struct of length 1 is a sorted struct with its length after.
        let length = if low == 14 || (kind == 13 && low == 1) {
            self.var_uint()? as usize
        } else {
            low as usize
        };
        let body = self.take(length)?.to_vec();
        let value = match kind {
            0 => return Some(None),
            2 | 3 => {
                let mut n: u64 = 0;
                for &b in body.iter().take(8) {
                    n = (n << 8) | b as u64;
                }
                let n = n.min(i64::MAX as u64) as i64;
                Value::Int(if kind == 3 { -n } else { n })
            }
            4 => match body.len() {
                0 => Value::Float(0.),
                4 => Value::Float(f32::from_be_bytes(body[..4].try_into().ok()?) as f64),
                8 => Value::Float(f64::from_be_bytes(body[..8].try_into().ok()?)),
                _ => return None,
            },
            5 => Value::Decimal(decimal(&body)?),
            6 => Value::Timestamp,
            7 => {
                let mut n: u32 = 0;
                for &b in body.iter().take(4) {
                    n = (n << 8) | b as u32;
                }
                Value::Symbol(n)
            }
            8 => Value::String(String::from_utf8_lossy(&body).into_owned()),
            9 | 10 => Value::Bytes(body),
            11 | 12 => {
                let mut inner = Reader {
                    bytes: &body,
                    at: 0,
                };
                let mut items = Vec::new();
                while inner.at < body.len() {
                    if let Some(item) = inner.value(depth + 1)? {
                        items.push(item);
                    }
                }
                Value::List(items)
            }
            13 => {
                let mut inner = Reader {
                    bytes: &body,
                    at: 0,
                };
                let mut fields = Vec::new();
                while inner.at < body.len() {
                    let field = inner.var_uint()? as u32;
                    if let Some(item) = inner.value(depth + 1)? {
                        fields.push((field, item));
                    }
                }
                Value::Struct(fields)
            }
            14 => {
                let mut inner = Reader {
                    bytes: &body,
                    at: 0,
                };
                let annotations_length = inner.var_uint()? as usize;
                let end = inner.at + annotations_length;
                let mut annotations = Vec::new();
                while inner.at < end {
                    annotations.push(inner.var_uint()? as u32);
                }
                let value = inner.value(depth + 1)??;
                Value::Annotated(annotations, Box::new(value))
            }
            _ => return None,
        };
        Some(Some(value))
    }
}

/// An Ion decimal (`VarInt` exponent, `Int` coefficient) as text.
fn decimal(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return Some("0".to_string());
    }
    // VarInt: the sign in the first byte's 0x40, the end in a byte's 0x80.
    let mut at = 0;
    let first = *body.first()?;
    let negative = first & 0x40 != 0;
    let mut exponent: i64 = (first & 0x3F) as i64;
    let mut done = first & 0x80 != 0;
    at += 1;
    while !done {
        let byte = *body.get(at)?;
        exponent = (exponent << 7) | (byte & 0x7F) as i64;
        done = byte & 0x80 != 0;
        at += 1;
    }
    if negative {
        exponent = -exponent;
    }
    let rest = &body[at..];
    let (negative, mut coefficient) = match rest.first() {
        None => (false, 0i128),
        Some(&b) => {
            let mut n = (b & 0x7F) as i128;
            for &b in &rest[1..rest.len().min(15)] {
                n = (n << 8) | b as i128;
            }
            (b & 0x80 != 0, n)
        }
    };
    if negative {
        coefficient = -coefficient;
    }
    let value = coefficient as f64 * 10f64.powi(exponent.clamp(-300, 300) as i32);
    Some(format!("{value}"))
}

#[cfg(test)]
pub(crate) mod write {
    //! A small Ion writer, for made KFX books in tests.
    use super::Value;

    pub(crate) fn var_uint(mut n: u64) -> Vec<u8> {
        let mut out = vec![(n & 0x7F) as u8 | 0x80];
        n >>= 7;
        while n > 0 {
            out.insert(0, (n & 0x7F) as u8);
            n >>= 7;
        }
        out
    }

    fn typed(kind: u8, body: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::new();
        if body.len() < 14 {
            out.push((kind << 4) | body.len() as u8);
        } else {
            out.push((kind << 4) | 14);
            out.extend(var_uint(body.len() as u64));
        }
        out.extend(body);
        out
    }

    fn uint(n: u64) -> Vec<u8> {
        let bytes = n.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        bytes[skip..].to_vec()
    }

    pub(crate) fn encode(value: &Value) -> Vec<u8> {
        match value {
            Value::Null => vec![0x0F],
            Value::Bool(b) => vec![0x10 | *b as u8],
            Value::Int(n) if *n >= 0 => typed(2, uint(*n as u64)),
            Value::Int(n) => typed(3, uint(n.unsigned_abs())),
            Value::Float(f) => typed(4, f.to_be_bytes().to_vec()),
            Value::Decimal(_) | Value::Timestamp => vec![0x0F],
            Value::Symbol(id) => typed(7, uint(*id as u64)),
            Value::String(s) => typed(8, s.as_bytes().to_vec()),
            Value::Bytes(b) => typed(10, b.clone()),
            Value::List(items) => typed(11, items.iter().flat_map(encode).collect()),
            Value::Struct(fields) => {
                let body: Vec<u8> = fields
                    .iter()
                    .flat_map(|(f, v)| {
                        let mut out = var_uint(*f as u64);
                        out.extend(encode(v));
                        out
                    })
                    .collect();
                // Length 1 means sorted: write such a body with the long form.
                if body.len() == 1 {
                    let mut out = vec![0xDE, 0x81];
                    out.extend(body);
                    out
                } else {
                    typed(13, body)
                }
            }
            Value::Annotated(annotations, inner) => {
                let ids: Vec<u8> = annotations
                    .iter()
                    .flat_map(|a| var_uint(*a as u64))
                    .collect();
                let mut body = var_uint(ids.len() as u64);
                body.extend(ids);
                body.extend(encode(inner));
                typed(14, body)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_through_the_writer() {
        let value = Value::Annotated(
            vec![3],
            Box::new(Value::Struct(vec![
                (
                    6,
                    Value::List(vec![Value::Struct(vec![
                        (4, Value::String("YJ_symbols".into())),
                        (8, Value::Int(851)),
                    ])]),
                ),
                (
                    7,
                    Value::List(vec![
                        Value::String("a long local symbol name".into()),
                        Value::Symbol(900),
                    ]),
                ),
                (155, Value::Int(-7)),
                (16, Value::Float(1.5)),
                (17, Value::Bool(true)),
            ])),
        );
        let mut bytes = BVM.to_vec();
        bytes.extend(write::encode(&value));
        bytes.extend(write::encode(&Value::String("x".repeat(300))));
        let read = read_all(&bytes);
        assert_eq!(read[0], value);
        assert_eq!(read[1].text().map(str::len), Some(300));
        assert_eq!(read[0].get(155).and_then(Value::int), Some(-7));
    }

    #[test]
    fn decimals_read_as_numbers() {
        // 15 × 10^-1: exponent VarInt -1 (0xC1), coefficient 15.
        assert_eq!(decimal(&[0xC1, 0x0F]).unwrap(), "1.5");
        assert_eq!(decimal(&[]).unwrap(), "0");
    }

    #[test]
    fn damage_ends_the_stream_without_panic() {
        assert!(read_all(&[0xDE, 0xFF, 0xFF]).is_empty());
        assert!(read_all(&[0xEE; 64]).len() <= 64);
        let deep: Vec<u8> = std::iter::repeat_n(0xB1, 200).collect();
        let _ = read_all(&deep);
    }
}
