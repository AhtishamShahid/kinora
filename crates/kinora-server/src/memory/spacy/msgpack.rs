//! Minimal MessagePack reader for spaCy's model files (`srsly` msgpack with
//! `msgpack-numpy` arrays): enough to load the tokenizer rules, the lookup
//! tables and the thinc weights. Arrays come back as [`Value::Array`]
//! when a map has the `msgpack-numpy` shape (`nd`, `type`, `shape`, `data`).

use anyhow::{Context, Result, bail, ensure};

#[derive(Debug, Clone)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i128),
    /// Decoded for completeness; the pipeline files read no scalar floats.
    Float(#[allow(dead_code)] f64),
    Str(String),
    Bin(Vec<u8>),
    List(Vec<Value>),
    Map(Vec<(Value, Value)>),
    /// A numpy array: dtype string (`<f4`, ...), shape, raw little-endian bytes.
    Array { dtype: String, shape: Vec<usize>, data: Vec<u8> },
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            Self::Bin(b) => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i128> {
        match self {
            Self::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_int().and_then(|i| u64::try_from(i).ok())
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Self::List(l) => Some(l),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&[(Value, Value)]> {
        match self {
            Self::Map(m) => Some(m),
            _ => None,
        }
    }

    /// The value under string key `key` of a map.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_map()?.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| v)
    }

    /// A `<f4` array as `f32`s, checked against `shape`.
    pub fn f32_array(&self, shape: &[usize]) -> Result<Vec<f32>> {
        let Self::Array { dtype, shape: s, data } = self else { bail!("not an array") };
        ensure!(dtype == "<f4", "array dtype {dtype}, want <f4");
        ensure!(s == shape, "array shape {s:?}, want {shape:?}");
        ensure!(data.len() == shape.iter().product::<usize>() * 4, "array data length");
        Ok(data.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }
}

/// Decode one MessagePack value (the whole buffer).
pub fn decode(buf: &[u8]) -> Result<Value> {
    let mut r = Reader { buf, pos: 0 };
    let v = r.value(0)?;
    ensure!(r.pos == buf.len(), "trailing bytes after msgpack value");
    Ok(v)
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.pos.checked_add(n).context("msgpack length overflow")?;
        let s = self.buf.get(self.pos..end).context("truncated msgpack")?;
        self.pos = end;
        Ok(s)
    }

    fn be(&mut self, n: usize) -> Result<u64> {
        Ok(self.take(n)?.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b)))
    }

    fn len(&mut self, n: usize) -> Result<usize> {
        Ok(usize::try_from(self.be(n)?)?)
    }

    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)] // two's complement reinterpretation
    fn value(&mut self, depth: usize) -> Result<Value> {
        ensure!(depth < 64, "msgpack nesting too deep");
        let b = self.take(1)?[0];
        Ok(match b {
            0x00..=0x7f => Value::Int(i128::from(b)),
            0x80..=0x8f => self.map(usize::from(b & 0x0f), depth)?,
            0x90..=0x9f => self.list(usize::from(b & 0x0f), depth)?,
            0xa0..=0xbf => self.string(usize::from(b & 0x1f))?,
            0xc0 => Value::Nil,
            0xc2 => Value::Bool(false),
            0xc3 => Value::Bool(true),
            0xc4..=0xc6 => {
                let n = self.len(1 << (b - 0xc4))?;
                Value::Bin(self.take(n)?.to_vec())
            }
            0xc7..=0xc9 => {
                let n = self.len(1 << (b - 0xc7))?;
                self.take(1 + n)?;
                Value::Nil
            }
            0xca => Value::Float(f64::from(f32::from_bits(self.be(4)? as u32))),
            0xcb => Value::Float(f64::from_bits(self.be(8)?)),
            0xcc..=0xcf => Value::Int(i128::from(self.be(1 << (b - 0xcc))?)),
            0xd0 => Value::Int(i128::from(self.be(1)? as u8 as i8)),
            0xd1 => Value::Int(i128::from(self.be(2)? as u16 as i16)),
            0xd2 => Value::Int(i128::from(self.be(4)? as u32 as i32)),
            0xd3 => Value::Int(i128::from(self.be(8)? as i64)),
            0xd4..=0xd8 => {
                self.take(1 + (1 << (b - 0xd4)))?;
                Value::Nil
            }
            0xd9..=0xdb => {
                let n = self.len(1 << (b - 0xd9))?;
                self.string(n)?
            }
            0xdc | 0xdd => {
                let n = self.len(2 << (b - 0xdc))?;
                self.list(n, depth)?
            }
            0xde | 0xdf => {
                let n = self.len(2 << (b - 0xde))?;
                self.map(n, depth)?
            }
            0xe0..=0xff => Value::Int(i128::from(b as i8)),
            0xc1 => bail!("invalid msgpack byte 0xc1"),
        })
    }

    fn string(&mut self, n: usize) -> Result<Value> {
        Ok(Value::Str(String::from_utf8(self.take(n)?.to_vec()).context("msgpack string is not UTF-8")?))
    }

    fn list(&mut self, n: usize, depth: usize) -> Result<Value> {
        let mut items = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            items.push(self.value(depth + 1)?);
        }
        Ok(Value::List(items))
    }

    fn map(&mut self, n: usize, depth: usize) -> Result<Value> {
        let mut items = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let k = self.value(depth + 1)?;
            let v = self.value(depth + 1)?;
            items.push((k, v));
        }
        let map = Value::Map(items);
        // msgpack-numpy: {nd: true, type: "<f4", kind: "", shape: [..], data: bin}
        if matches!(map.get("nd"), Some(Value::Bool(true))) {
            let dtype = map.get("type").and_then(Value::as_str).context("numpy array without type")?.to_owned();
            let shape = map
                .get("shape")
                .and_then(Value::as_list)
                .context("numpy array without shape")?
                .iter()
                .map(|d| d.as_u64().and_then(|d| usize::try_from(d).ok()).context("bad array dimension"))
                .collect::<Result<Vec<_>>>()?;
            let Some(Value::Bin(data)) = map.get("data") else { bail!("numpy array without data") };
            return Ok(Value::Array { dtype, shape, data: data.clone() });
        }
        Ok(map)
    }
}
