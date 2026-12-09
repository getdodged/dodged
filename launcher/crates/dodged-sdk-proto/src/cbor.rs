//! Deterministic CBOR of DODGED (protocol §1: RFC 8949 §4.2.1 — unsigned
//! map keys in ascending order, shortest heads), the subset below. One codec
//! for every CBOR format of the crate. The value of an unknown key is of the
//! same subset: anything else does not decode, and the message is refused.
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    U(u64),
    B(Vec<u8>),
    T(String),
    A(Vec<Value>),
    M(Map),
    Bool(bool),
}
/// Maps have unsigned keys; `BTreeMap` order is the canonical key order.
pub type Map = BTreeMap<u64, Value>;

fn head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xff => out.extend([m | 24, n as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend((n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(m | 26);
            out.extend((n as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend(n.to_be_bytes());
        }
    }
}

impl Value {
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Value::U(n) => head(out, 0, *n),
            Value::B(b) => {
                head(out, 2, b.len() as u64);
                out.extend_from_slice(b);
            }
            Value::T(s) => {
                head(out, 3, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Value::A(items) => {
                head(out, 4, items.len() as u64);
                items.iter().for_each(|v| v.encode(out));
            }
            Value::M(map) => encode_map(map, out),
            Value::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
        }
    }

    /// Only the canonical encoding of the subset is accepted: shortest
    /// heads, strictly ascending unsigned map keys, no trailing bytes.
    pub fn decode(bytes: &[u8]) -> Option<Value> {
        let mut reader = Reader { bytes, at: 0 };
        let value = reader.value(0)?;
        (reader.at == bytes.len()).then_some(value)
    }
}

pub fn encode_map(map: &Map, out: &mut Vec<u8>) {
    head(out, 5, map.len() as u64);
    for (key, value) in map {
        head(out, 0, *key);
        value.encode(out);
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: u64) -> Option<&'a [u8]> {
        let end = self.at.checked_add(usize::try_from(n).ok()?)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn head(&mut self) -> Option<(u8, u64)> {
        let first = *self.take(1)?.first()?;
        let info = first & 31;
        let n = match info {
            0..=23 => u64::from(info),
            24..=27 => {
                let width = 1usize << (info - 24);
                let n = self
                    .take(width as u64)?
                    .iter()
                    .fold(0u64, |n, b| (n << 8) | u64::from(*b));
                // Shortest form only.
                let min = if width == 1 { 24 } else { 1u64 << (4 * width) };
                if n < min {
                    return None;
                }
                n
            }
            _ => return None,
        };
        Some((first >> 5, n))
    }

    fn value(&mut self, depth: u8) -> Option<Value> {
        if depth > 8 {
            return None;
        }
        let remaining = (self.bytes.len() - self.at) as u64;
        Some(match self.head()? {
            (0, n) => Value::U(n),
            (2, n) => Value::B(self.take(n)?.to_vec()),
            (3, n) => Value::T(String::from_utf8(self.take(n)?.to_vec()).ok()?),
            (4, n) if n <= remaining => Value::A(
                (0..n)
                    .map(|_| self.value(depth + 1))
                    .collect::<Option<_>>()?,
            ),
            (5, n) if n <= remaining => {
                let mut map = Map::new();
                for _ in 0..n {
                    let (0, key) = self.head()? else {
                        return None;
                    };
                    if map.last_key_value().is_some_and(|(last, _)| *last >= key) {
                        return None;
                    }
                    map.insert(key, self.value(depth + 1)?);
                }
                Value::M(map)
            }
            (7, 20) => Value::Bool(false),
            (7, 21) => Value::Bool(true),
            _ => return None,
        })
    }
}

pub fn get_u(map: &Map, key: u64) -> Option<u64> {
    match map.get(&key)? {
        Value::U(n) => Some(*n),
        _ => None,
    }
}
pub fn get_b(map: &Map, key: u64) -> Option<&[u8]> {
    match map.get(&key)? {
        Value::B(b) => Some(b),
        _ => None,
    }
}
pub fn get_t(map: &Map, key: u64) -> Option<&str> {
    match map.get(&key)? {
        Value::T(s) => Some(s),
        _ => None,
    }
}
pub(crate) fn get_32(map: &Map, key: u64) -> Option<[u8; 32]> {
    get_b(map, key)?.try_into().ok()
}
