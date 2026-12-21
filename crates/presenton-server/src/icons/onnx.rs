//! Just enough of the ONNX protobuf format to find a BERT export's weights:
//! the graph's initializers (name, shape, where their `raw_data` sits in the
//! file) and, for each `MatMul` node, which initializer it multiplies by.
//!
//! Nothing but the small protobuf framing is read here; tensor bytes are
//! skipped (seeked over) and read later, straight into their final buffer.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

const FLOAT: i64 = 1;

pub(crate) struct Initializer {
    pub(crate) dims: Vec<usize>,
    pub(crate) data_type: i64,
    /// Byte offset and length of `raw_data` in the file.
    pub(crate) raw: Option<(u64, u64)>,
}

pub(crate) struct OnnxIndex {
    pub(crate) initializers: HashMap<String, Initializer>,
    /// `MatMul` node name → name of its initializer operand.
    pub(crate) matmul_weights: HashMap<String, String>,
}

impl OnnxIndex {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let len = file.metadata()?.len();
        let mut reader = Wire { inner: BufReader::with_capacity(64 * 1024, file), pos: 0 };
        let mut index = Self { initializers: HashMap::new(), matmul_weights: HashMap::new() };
        let mut nodes = Vec::new();
        // ModelProto: graph = 7.
        while reader.pos < len {
            let (field, wire) = reader.key()?;
            if field == 7 && wire == 2 {
                let end = reader.end_of_len()?;
                index.read_graph(&mut reader, end, &mut nodes)?;
            } else {
                reader.skip(wire)?;
            }
        }
        for (name, op, inputs) in nodes {
            if op == "MatMul"
                && let Some(weight) = inputs.into_iter().find(|i| index.initializers.contains_key(i))
            {
                index.matmul_weights.insert(name, weight);
            }
        }
        Ok(index)
    }

    /// GraphProto: node = 1, initializer = 5.
    fn read_graph(&mut self, r: &mut FileWire, end: u64, nodes: &mut Vec<(String, String, Vec<String>)>) -> Result<()> {
        while r.pos < end {
            let (field, wire) = r.key()?;
            match (field, wire) {
                (1, 2) => {
                    let bytes = r.bytes()?;
                    nodes.push(parse_node(&bytes)?);
                }
                (5, 2) => {
                    let end = r.end_of_len()?;
                    let (name, init) = read_tensor(r, end)?;
                    self.initializers.insert(name, init);
                }
                _ => r.skip(wire)?,
            }
        }
        ensure!(r.pos == end, "malformed graph");
        Ok(())
    }

    /// The `f32` initializer `name`, checked against `dims`.
    pub(crate) fn float(&self, name: &str, dims: &[usize]) -> Result<(u64, u64)> {
        let init = self.initializers.get(name).with_context(|| format!("model lacks {name}"))?;
        ensure!(init.data_type == FLOAT, "{name} is not float32");
        ensure!(init.dims == dims, "{name} has shape {:?}, expected {dims:?}", init.dims);
        let (offset, len) = init.raw.with_context(|| format!("{name} has no raw_data"))?;
        ensure!(len == 4 * dims.iter().product::<usize>() as u64, "{name} has {len} bytes");
        Ok((offset, len))
    }
}

/// TensorProto: dims = 1, data_type = 2, name = 8, raw_data = 9.
fn read_tensor(r: &mut FileWire, end: u64) -> Result<(String, Initializer)> {
    let mut name = String::new();
    let mut init = Initializer { dims: Vec::new(), data_type: 0, raw: None };
    while r.pos < end {
        let (field, wire) = r.key()?;
        match (field, wire) {
            (1, 0) => init.dims.push(usize::try_from(r.varint()?)?),
            (1, 2) => {
                let packed_end = r.end_of_len()?;
                while r.pos < packed_end {
                    init.dims.push(usize::try_from(r.varint()?)?);
                }
            }
            (2, 0) => init.data_type = i64::try_from(r.varint()?)?,
            (8, 2) => name = String::from_utf8(r.bytes()?)?,
            (9, 2) => {
                let len = r.varint()?;
                init.raw = Some((r.pos, len));
                r.seek_forward(len)?;
            }
            _ => r.skip(wire)?,
        }
    }
    ensure!(r.pos == end, "malformed tensor {name}");
    Ok((name, init))
}

/// NodeProto: input = 1, name = 3, op_type = 4.
fn parse_node(mut bytes: &[u8]) -> Result<(String, String, Vec<String>)> {
    let (mut name, mut op, mut inputs) = (String::new(), String::new(), Vec::new());
    let mut r = Wire { inner: &mut bytes, pos: 0 };
    while !r.inner.is_empty() {
        let (field, wire) = r.key()?;
        match (field, wire) {
            (1, 2) => inputs.push(String::from_utf8(r.bytes()?)?),
            (3, 2) => name = String::from_utf8(r.bytes()?)?,
            (4, 2) => op = String::from_utf8(r.bytes()?)?,
            _ => r.skip(wire)?,
        }
    }
    Ok((name, op, inputs))
}

type FileWire = Wire<BufReader<File>>;

/// Protobuf wire-format reader tracking its byte position.
struct Wire<R> {
    inner: R,
    pos: u64,
}

impl<R: Read> Wire<R> {
    fn byte(&mut self) -> Result<u8> {
        let mut b = [0u8];
        self.inner.read_exact(&mut b).context("unexpected end of model file")?;
        self.pos += 1;
        Ok(b[0])
    }

    fn varint(&mut self) -> Result<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        bail!("varint too long")
    }

    fn key(&mut self) -> Result<(u64, u8)> {
        let key = self.varint()?;
        Ok((key >> 3, (key & 7) as u8))
    }

    fn end_of_len(&mut self) -> Result<u64> {
        let len = self.varint()?;
        self.pos.checked_add(len).context("length overflow")
    }

    fn bytes(&mut self) -> Result<Vec<u8>> {
        let len = usize::try_from(self.varint()?)?;
        ensure!(len <= 1 << 20, "unexpectedly long field");
        let mut buf = vec![0; len];
        self.inner.read_exact(&mut buf).context("unexpected end of model file")?;
        self.pos += len as u64;
        Ok(buf)
    }

    fn skip(&mut self, wire: u8) -> Result<()> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => self.skip_bytes(8)?,
            2 => {
                let len = self.varint()?;
                self.skip_bytes(len)?;
            }
            5 => self.skip_bytes(4)?,
            _ => bail!("unsupported protobuf wire type {wire}"),
        }
        Ok(())
    }

    fn skip_bytes(&mut self, len: u64) -> Result<()> {
        let copied = std::io::copy(&mut (&mut self.inner).take(len), &mut std::io::sink())?;
        ensure!(copied == len, "unexpected end of model file");
        self.pos += len;
        Ok(())
    }
}

impl Wire<BufReader<File>> {
    fn seek_forward(&mut self, len: u64) -> Result<()> {
        self.inner.seek_relative(i64::try_from(len)?)?;
        self.pos += len;
        Ok(())
    }
}

/// Read `len` bytes of little-endian `f32` at `offset` and append them to `out`.
pub(crate) fn read_f32s(file: &mut File, offset: u64, len: u64, out: &mut Vec<f32>) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    let mut remaining = usize::try_from(len)?;
    let mut buf = vec![0u8; remaining.min(64 * 1024)];
    while remaining > 0 {
        let chunk = &mut buf[..remaining.min(64 * 1024)];
        file.read_exact(chunk).context("unexpected end of model file")?;
        out.extend(chunk.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        remaining -= chunk.len();
    }
    Ok(())
}
