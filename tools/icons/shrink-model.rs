//! Shrink the icon-search model (all-MiniLM-L6-v2 `model.onnx`, fp32) to
//! about half its size: 16-bit integer weights with one `f32` scale per
//! output column of every `MatMul` weight and per row of the word-embedding
//! table. All other tensors stay as they are.
//!
//! Std only, one file, deterministic. The Dockerfile's `icon-model` stage runs
//!
//! ```sh
//! rustc -O --edition 2024 shrink-model.rs && ./shrink-model model.onnx out/model.onnx
//! ```
//!
//! The result is still a standard ONNX model: initializer `X` becomes
//! `X_quantized` (INT16) and `X_scale`, and `Cast` + `Mul` nodes at the start
//! of the graph recompute `X`. `icons/embedder.rs` reads the two initializers
//! directly. Why int16 and not f16 or int8: see docker/README.md.
//! `crates/presenton-server/tests/icons.rs` includes this file and checks the
//! converted model against the Python search results.

use std::collections::HashSet;

const FLOAT: u64 = 1;
const INT16: u64 = 5;
/// Protobuf wire types.
const VARINT: u8 = 0;
const LEN: u8 = 2;

type Result<T> = std::result::Result<T, String>;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        return Err("usage: shrink-model <model.onnx> <out.onnx>".to_owned());
    };
    let model = std::fs::read(input).map_err(|e| format!("reading {input}: {e}"))?;
    let small = shrink(&model)?;
    std::fs::write(output, &small).map_err(|e| format!("writing {output}: {e}"))?;
    println!("{output}: {} -> {} bytes", model.len(), small.len());
    Ok(())
}

/// Convert the serialized ONNX model `model`.
pub fn shrink(model: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(model.len() / 2 + (1 << 20));
    let mut converted = 0;
    for field in fields(model) {
        let field = field?;
        // ModelProto: graph = 7.
        if field.number == 7 && field.wire == LEN {
            let graph;
            (graph, converted) = shrink_graph(field.payload)?;
            put_bytes(&mut out, 7, &graph);
        } else {
            out.extend_from_slice(field.raw);
        }
    }
    if converted == 0 {
        return Err("no fp32 weights to convert".to_owned());
    }
    Ok(out)
}

/// GraphProto: node = 1, initializer = 5. Returns the graph and how many weights were converted.
fn shrink_graph(graph: &[u8]) -> Result<(Vec<u8>, usize)> {
    let mut matmul_inputs = HashSet::new();
    for field in fields(graph) {
        let field = field?;
        if field.number == 1 {
            // NodeProto: input = 1, op_type = 4.
            let node: Vec<Field> = fields(field.payload).collect::<Result<_>>()?;
            if node.iter().any(|f| f.number == 4 && f.payload == b"MatMul") {
                matmul_inputs.extend(node.iter().filter(|f| f.number == 1).map(|f| f.payload));
            }
        }
    }
    // The nodes recomputing the weights come first: graph nodes are topologically sorted.
    let (mut nodes, mut rest, mut converted) = (Vec::new(), Vec::new(), 0);
    for field in fields(graph) {
        let field = field?;
        if field.number == 5 {
            let tensor = Tensor::parse(field.payload)?;
            let by_column = matmul_inputs.contains(tensor.name.as_bytes());
            if let [rows, cols] = tensor.dims[..]
                && tensor.data_type == FLOAT
                && (by_column || tensor.name == "embeddings.word_embeddings.weight")
            {
                quantize(&tensor, rows, cols, by_column, &mut nodes, &mut rest)?;
                converted += 1;
                continue;
            }
        }
        rest.extend_from_slice(field.raw);
    }
    nodes.append(&mut rest);
    Ok((nodes, converted))
}

fn quantize(
    tensor: &Tensor,
    rows: usize,
    cols: usize,
    by_column: bool,
    nodes: &mut Vec<u8>,
    initializers: &mut Vec<u8>,
) -> Result<()> {
    let name = &tensor.name;
    let values: Vec<f32> =
        tensor.raw.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if tensor.raw.len() != 4 * rows * cols || values.iter().any(|v| !v.is_finite()) {
        return Err(format!("{name}: malformed data"));
    }
    let group = |i: usize| if by_column { i % cols } else { i / cols };
    let mut scales = vec![0f32; if by_column { cols } else { rows }];
    for (i, v) in values.iter().enumerate() {
        scales[group(i)] = scales[group(i)].max(v.abs());
    }
    for scale in &mut scales {
        *scale = if *scale == 0.0 { 1.0 } else { *scale / f32::from(i16::MAX) };
    }
    #[allow(clippy::cast_possible_truncation)] // |v / scale| <= 32767, and `as` saturates
    let quantized: Vec<u8> =
        values.iter().enumerate().flat_map(|(i, v)| ((v / scales[group(i)]).round() as i16).to_le_bytes()).collect();
    let scale_bytes: Vec<u8> = scales.iter().flat_map(|s| s.to_le_bytes()).collect();
    let scale_dims = if by_column { vec![cols] } else { vec![rows, 1] };
    let (quantized_name, integers, scale_name) =
        (format!("{name}_quantized"), format!("{name}_integers"), format!("{name}_scale"));
    put_bytes(initializers, 5, &encode_tensor(&quantized_name, &[rows, cols], INT16, &quantized));
    put_bytes(initializers, 5, &encode_tensor(&scale_name, &scale_dims, FLOAT, &scale_bytes));

    // AttributeProto: name = 1, i = 3, type = 20 (INT = 2).
    let mut to = Vec::new();
    put_bytes(&mut to, 1, b"to");
    put_varint(&mut to, 3, FLOAT);
    put_varint(&mut to, 20, 2);
    put_bytes(nodes, 1, &encode_node("Cast", &[&quantized_name], &integers, Some(&to)));
    put_bytes(nodes, 1, &encode_node("Mul", &[&integers, &scale_name], name, None));
    Ok(())
}

/// TensorProto: dims = 1, data_type = 2, name = 8, raw_data = 9.
struct Tensor<'a> {
    name: String,
    dims: Vec<usize>,
    data_type: u64,
    raw: &'a [u8],
}

impl<'a> Tensor<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut tensor = Self { name: String::new(), dims: Vec::new(), data_type: 0, raw: &[] };
        let dim = |v: u64| usize::try_from(v).map_err(|e| e.to_string());
        for field in fields(bytes) {
            let field = field?;
            match (field.number, field.wire) {
                (1, VARINT) => tensor.dims.push(dim(field.value)?),
                (1, LEN) => {
                    let mut packed = field.payload;
                    while !packed.is_empty() {
                        tensor.dims.push(dim(varint(&mut packed)?)?);
                    }
                }
                (2, VARINT) => tensor.data_type = field.value,
                (8, LEN) => tensor.name = String::from_utf8(field.payload.to_vec()).map_err(|e| e.to_string())?,
                (9, LEN) => tensor.raw = field.payload,
                _ => {}
            }
        }
        Ok(tensor)
    }
}

fn encode_tensor(name: &str, dims: &[usize], data_type: u64, raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 100);
    for &dim in dims {
        put_varint(&mut out, 1, dim as u64);
    }
    put_varint(&mut out, 2, data_type);
    put_bytes(&mut out, 8, name.as_bytes());
    put_bytes(&mut out, 9, raw);
    out
}

/// NodeProto: input = 1, output = 2, name = 3, op_type = 4, attribute = 5.
fn encode_node(op: &str, inputs: &[&str], output: &str, attribute: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    for input in inputs {
        put_bytes(&mut out, 1, input.as_bytes());
    }
    put_bytes(&mut out, 2, output.as_bytes());
    put_bytes(&mut out, 3, format!("{output}/{op}").as_bytes());
    put_bytes(&mut out, 4, op.as_bytes());
    if let Some(attribute) = attribute {
        put_bytes(&mut out, 5, attribute);
    }
    out
}

struct Field<'a> {
    number: u64,
    wire: u8,
    /// Value of a varint field.
    value: u64,
    /// Content of a length-delimited field.
    payload: &'a [u8],
    /// The whole field, key included.
    raw: &'a [u8],
}

/// The top-level fields of a protobuf message.
fn fields(mut rest: &[u8]) -> impl Iterator<Item = Result<Field<'_>>> {
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let field = next_field(&mut rest);
        if field.is_err() {
            rest = &[];
        }
        Some(field)
    })
}

fn next_field<'a>(rest: &mut &'a [u8]) -> Result<Field<'a>> {
    let start = *rest;
    let key = varint(rest)?;
    let (number, wire) = (key >> 3, (key & 7) as u8);
    let (mut value, mut payload) = (0, &start[..0]);
    match wire {
        VARINT => value = varint(rest)?,
        1 => payload = take(rest, 8)?,
        LEN => {
            let len = varint(rest)?;
            payload = take(rest, len)?;
        }
        5 => payload = take(rest, 4)?,
        _ => return Err(format!("unsupported protobuf wire type {wire}")),
    }
    Ok(Field { number, wire, value, payload, raw: &start[..start.len() - rest.len()] })
}

fn take<'a>(rest: &mut &'a [u8], len: u64) -> Result<&'a [u8]> {
    let (head, tail) = usize::try_from(len).ok().and_then(|n| rest.split_at_checked(n)).ok_or("truncated model")?;
    *rest = tail;
    Ok(head)
}

fn varint(rest: &mut &[u8]) -> Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = take(rest, 1)?[0];
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("varint too long".to_owned())
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push((value & 0x7f) as u8);
}

fn put_varint(out: &mut Vec<u8>, number: u64, value: u64) {
    push_varint(out, (number << 3) | u64::from(VARINT));
    push_varint(out, value);
}

fn put_bytes(out: &mut Vec<u8>, number: u64, bytes: &[u8]) {
    push_varint(out, (number << 3) | u64::from(LEN));
    push_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}
