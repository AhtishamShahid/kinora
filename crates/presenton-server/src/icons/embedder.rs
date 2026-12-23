//! Sentence embedding with all-MiniLM-L6-v2, computed from the weights in
//! fastembed's `model.onnx` by a small BERT forward pass that follows the
//! exported graph op for op (embeddings sum + LayerNorm; per layer Q/K/V,
//! `softmax(QKᵀ / √d)·V`, dense + residual + LayerNorm, erf-GELU FFN +
//! residual + LayerNorm), then fastembed's `PooledNormalizedEmbedding`:
//! mean pooling over the attention mask in `f64`, L2 normalisation in `f64`
//! (norm clamped at 1e-12), cast to `f32`.
//!
//! A search embeds one unpadded sequence, so the attention mask is all ones
//! and the graph's additive mask term (`(1 - mask) · f32::MIN`) is zero.
//!
//! Memory: every weight except the word embeddings lives in one contiguous
//! buffer (~44 MB for MiniLM-L6: a single allocation far above glibc's mmap
//! threshold, returned to the OS when the model is dropped). The
//! word-embedding table (~47 MB) is not loaded: the rows a query needs are
//! read from `model.onnx` on demand.

use std::fs::File;
use std::ops::Range;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::onnx::{OnnxIndex, read_f32s};
use super::tokenizer::BertTokenizer;

pub(crate) struct Embedder {
    tokenizer: BertTokenizer,
    config: BertConfig,
    weights: Vec<f32>,
    position: Range<usize>,
    token_type: Range<usize>,
    embeddings_norm: Norm,
    layers: Vec<Layer>,
    /// `model.onnx`, for word-embedding rows at `word_offset`.
    model_file: Mutex<File>,
    word_offset: u64,
    arch: pulp::Arch,
}

#[derive(Deserialize)]
struct BertConfig {
    hidden_size: usize,
    num_attention_heads: usize,
    num_hidden_layers: usize,
    intermediate_size: usize,
    #[serde(default = "default_eps")]
    layer_norm_eps: f32,
    max_position_embeddings: usize,
    vocab_size: usize,
    #[serde(default = "default_act")]
    hidden_act: String,
}

fn default_eps() -> f32 {
    1e-12
}

fn default_act() -> String {
    "gelu".to_owned()
}

struct Linear {
    weight: Range<usize>,
    bias: Range<usize>,
    inputs: usize,
    outputs: usize,
}

struct Norm {
    weight: Range<usize>,
    bias: Range<usize>,
}

struct Layer {
    query: Linear,
    key: Linear,
    value: Linear,
    attention_out: Linear,
    attention_norm: Norm,
    intermediate: Linear,
    output: Linear,
    output_norm: Norm,
}

/// Collects tensor locations; they are then read into one buffer.
struct Plan<'a> {
    index: &'a OnnxIndex,
    tensors: Vec<(u64, u64)>,
    len: usize,
}

impl Plan<'_> {
    fn tensor(&mut self, name: &str, dims: &[usize]) -> Result<Range<usize>> {
        let (offset, bytes) = self.index.float(name, dims)?;
        let start = self.len;
        self.len += usize::try_from(bytes / 4)?;
        self.tensors.push((offset, bytes));
        Ok(start..self.len)
    }

    fn linear(&mut self, layer: usize, path: &str, inputs: usize, outputs: usize) -> Result<Linear> {
        let node = format!("/encoder/layer.{layer}/{path}/MatMul");
        let weight = self.index.matmul_weights.get(&node).with_context(|| format!("model lacks {node}"))?.clone();
        let bias = format!("encoder.layer.{layer}.{}.bias", path.replace('/', "."));
        Ok(Linear {
            weight: self.tensor(&weight, &[inputs, outputs])?,
            bias: self.tensor(&bias, &[outputs])?,
            inputs,
            outputs,
        })
    }

    fn norm(&mut self, prefix: &str, hidden: usize) -> Result<Norm> {
        Ok(Norm {
            weight: self.tensor(&format!("{prefix}.LayerNorm.weight"), &[hidden])?,
            bias: self.tensor(&format!("{prefix}.LayerNorm.bias"), &[hidden])?,
        })
    }
}

impl Embedder {
    /// Load the tokenizer, `config.json` and the weights of `model.onnx` from `model_dir`.
    pub(crate) fn load(model_dir: &Path) -> Result<Self> {
        Self::load_file(model_dir, "model.onnx")
    }

    /// [`Self::load`] with another ONNX file name (mem0's embedders).
    pub(crate) fn load_file(model_dir: &Path, model_file: &str) -> Result<Self> {
        let tokenizer = BertTokenizer::load(model_dir)?;
        let config_path = model_dir.join("config.json");
        let config: BertConfig = serde_json::from_slice(
            &std::fs::read(&config_path).with_context(|| format!("reading {}", config_path.display()))?,
        )
        .context("parsing config.json")?;
        let hidden = config.hidden_size;
        ensure!(config.hidden_act == "gelu", "unsupported activation {}", config.hidden_act);
        ensure!(
            config.num_attention_heads > 0 && hidden.is_multiple_of(config.num_attention_heads),
            "bad attention head count"
        );
        ensure!(config.max_position_embeddings >= tokenizer.max_length(), "context longer than the position table");
        ensure!(usize::try_from(tokenizer.max_id())? < config.vocab_size, "tokenizer ids exceed the embedding table");

        let path = model_dir.join(model_file);
        let index = OnnxIndex::read(&path)?;
        let (word_offset, _) = index.float("embeddings.word_embeddings.weight", &[config.vocab_size, hidden])?;

        let mut plan = Plan { index: &index, tensors: Vec::new(), len: 0 };
        let position =
            plan.tensor("embeddings.position_embeddings.weight", &[config.max_position_embeddings, hidden])?;
        let token_types = index
            .initializers
            .get("embeddings.token_type_embeddings.weight")
            .and_then(|t| t.dims.first().copied())
            .unwrap_or(1);
        let token_type = plan.tensor("embeddings.token_type_embeddings.weight", &[token_types, hidden])?;
        let embeddings_norm = plan.norm("embeddings", hidden)?;
        let inner = config.intermediate_size;
        let mut layers = Vec::with_capacity(config.num_hidden_layers);
        for i in 0..config.num_hidden_layers {
            layers.push(Layer {
                query: plan.linear(i, "attention/self/query", hidden, hidden)?,
                key: plan.linear(i, "attention/self/key", hidden, hidden)?,
                value: plan.linear(i, "attention/self/value", hidden, hidden)?,
                attention_out: plan.linear(i, "attention/output/dense", hidden, hidden)?,
                attention_norm: plan.norm(&format!("encoder.layer.{i}.attention.output"), hidden)?,
                intermediate: plan.linear(i, "intermediate/dense", hidden, inner)?,
                output: plan.linear(i, "output/dense", inner, hidden)?,
                output_norm: plan.norm(&format!("encoder.layer.{i}.output"), hidden)?,
            });
        }
        let next_layer = format!("encoder.layer.{}.output.dense.bias", config.num_hidden_layers);
        ensure!(!index.initializers.contains_key(&next_layer), "model has more layers than config.json");

        let mut file = File::open(&path).with_context(|| format!("opening {}", path.display()))?;
        let mut weights = Vec::with_capacity(plan.len);
        for &(offset, bytes) in &plan.tensors {
            read_f32s(&mut file, offset, bytes, &mut weights)?;
        }
        for linear in
            layers.iter().flat_map(|l| [&l.query, &l.key, &l.value, &l.attention_out, &l.intermediate, &l.output])
        {
            ensure!(linear.outputs.is_multiple_of(COLS_TILE), "layer width not a multiple of {COLS_TILE}");
            pack_strips(&mut weights[linear.weight.clone()], linear.inputs, linear.outputs);
        }
        Ok(Self {
            tokenizer,
            config,
            weights,
            position,
            token_type,
            embeddings_norm,
            layers,
            model_file: Mutex::new(file),
            word_offset,
            arch: pulp::Arch::new(),
        })
    }

    pub(crate) fn dim(&self) -> usize {
        self.config.hidden_size
    }

    pub(crate) fn token_ids(&self, text: &str) -> Vec<u32> {
        self.tokenizer.encode(text)
    }

    /// Unit-length embedding of `text`.
    pub(crate) fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let ids = self.tokenizer.encode(text);
        let hidden = self.last_hidden_state(&ids)?;
        // Every token is attended (single unpadded sequence), so the mask sum is the length.
        let mut pooled = vec![0f64; self.dim()];
        for row in hidden.chunks_exact(self.dim()) {
            for (acc, &x) in pooled.iter_mut().zip(row) {
                *acc += f64::from(x);
            }
        }
        #[allow(clippy::cast_precision_loss)] // at most a few hundred tokens
        let count = ids.len() as f64;
        for acc in &mut pooled {
            *acc /= count;
        }
        let norm = pooled.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
        #[allow(clippy::cast_possible_truncation)] // the f64 -> f32 cast fastembed does
        Ok(pooled.iter().map(|x| (x / norm) as f32).collect())
    }

    /// fastembed's CLS pooling (`normalize(output[:, 0])`): the first
    /// token's hidden state, L2-normalised in `f32` (norm 0 → 1e-12).
    pub(crate) fn embed_cls(&self, text: &str) -> Result<Vec<f32>> {
        let ids = self.tokenizer.encode(text);
        let hidden = self.last_hidden_state(&ids)?;
        let cls = &hidden[..self.dim()];
        let mut norm = cls.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm == 0.0 {
            norm = 1e-12;
        }
        Ok(cls.iter().map(|x| x / norm).collect())
    }

    fn w(&self, range: &Range<usize>) -> &[f32] {
        &self.weights[range.clone()]
    }

    /// The model's `last_hidden_state` for one sequence: `len × hidden`, row-major.
    fn last_hidden_state(&self, ids: &[u32]) -> Result<Vec<f32>> {
        let (len, dim) = (ids.len(), self.dim());
        ensure!(len <= self.config.max_position_embeddings, "sequence too long");
        let row_bytes = u64::try_from(dim)? * 4;
        let mut x = Vec::with_capacity(len * dim);
        {
            let mut file = self.model_file.lock().unwrap_or_else(PoisonError::into_inner);
            let mut word = Vec::with_capacity(dim);
            let token_type = &self.w(&self.token_type)[..dim];
            for (i, &id) in ids.iter().enumerate() {
                word.clear();
                read_f32s(&mut file, self.word_offset + u64::from(id) * row_bytes, row_bytes, &mut word)?;
                let position = &self.w(&self.position)[i * dim..(i + 1) * dim];
                x.extend((0..dim).map(|j| (word[j] + token_type[j]) + position[j]));
            }
        }
        self.layer_norm(&mut x, &self.embeddings_norm);

        let heads = self.config.num_attention_heads;
        let head_dim = dim / heads;
        #[allow(clippy::cast_precision_loss)] // small integer
        let scale = (head_dim as f32).sqrt();
        let (mut q_h, mut k_t, mut v_h) =
            (vec![0.0; len * head_dim], vec![0.0; head_dim * len], vec![0.0; len * head_dim]);
        let (mut scores, mut context_h) = (vec![0.0; len * len], vec![0.0; len * head_dim]);
        for layer in &self.layers {
            let q = self.linear(&x, &layer.query);
            let k = self.linear(&x, &layer.key);
            let v = self.linear(&x, &layer.value);
            let mut context = vec![0.0; len * dim];
            for h in 0..heads {
                let cols = h * head_dim..(h + 1) * head_dim;
                for i in 0..len {
                    q_h[i * head_dim..(i + 1) * head_dim].copy_from_slice(&q[i * dim..][cols.clone()]);
                    v_h[i * head_dim..(i + 1) * head_dim].copy_from_slice(&v[i * dim..][cols.clone()]);
                    for (c, &value) in k[i * dim..][cols.clone()].iter().enumerate() {
                        k_t[c * len + i] = value;
                    }
                }
                self.matmul(&q_h, &k_t, &mut scores, head_dim, len);
                for row in scores.chunks_exact_mut(len) {
                    for s in row.iter_mut() {
                        *s /= scale;
                    }
                    let max = row.iter().fold(f32::NEG_INFINITY, |m, &s| m.max(s));
                    for s in row.iter_mut() {
                        *s = flush_subnormal((*s - max).exp());
                    }
                    let sum: f32 = row.iter().sum();
                    for s in row.iter_mut() {
                        *s /= sum;
                    }
                }
                self.matmul(&scores, &v_h, &mut context_h, len, head_dim);
                for i in 0..len {
                    context[i * dim..][cols.clone()].copy_from_slice(&context_h[i * head_dim..(i + 1) * head_dim]);
                }
            }
            let mut attention = self.linear(&context, &layer.attention_out);
            for (a, &r) in attention.iter_mut().zip(&x) {
                *a += r;
            }
            self.layer_norm(&mut attention, &layer.attention_norm);

            let mut intermediate = self.linear(&attention, &layer.intermediate);
            for h in &mut intermediate {
                *h = flush_subnormal((*h * (libm::erff(*h / std::f32::consts::SQRT_2) + 1.0)) * 0.5);
            }
            let mut output = self.linear(&intermediate, &layer.output);
            for (o, &r) in output.iter_mut().zip(&attention) {
                *o += r;
            }
            self.layer_norm(&mut output, &layer.output_norm);
            x = output;
        }
        Ok(x)
    }

    /// `out = a · b` for row-major `a` (`rows × inner`) and `b` (`inner × cols`).
    fn matmul(&self, a: &[f32], b: &[f32], out: &mut [f32], inner: usize, cols: usize) {
        self.arch.dispatch(MatMul { a, b, out, inner, cols, packed: false });
    }

    /// `bias + input · weight` (the graph's `inputs × outputs` MatMul operand, strip-packed at load).
    fn linear(&self, input: &[f32], linear: &Linear) -> Vec<f32> {
        let mut out = vec![0.0; input.len() / linear.inputs * linear.outputs];
        let (a, b, inner, cols) = (input, self.w(&linear.weight), linear.inputs, linear.outputs);
        self.arch.dispatch(MatMul { a, b, out: &mut out, inner, cols, packed: true });
        let bias = self.w(&linear.bias);
        for row in out.chunks_exact_mut(linear.outputs) {
            for (y, &b) in row.iter_mut().zip(bias) {
                *y += b;
            }
        }
        out
    }

    /// The exported LayerNorm: `(x - mean) / sqrt(mean((x - mean)²) + eps) * w + b`.
    fn layer_norm(&self, x: &mut [f32], norm: &Norm) {
        let (weight, bias) = (self.w(&norm.weight), self.w(&norm.bias));
        let dim = self.dim();
        #[allow(clippy::cast_precision_loss)] // hidden size
        let n = dim as f32;
        for row in x.chunks_exact_mut(dim) {
            let mean = row.iter().sum::<f32>() / n;
            for v in row.iter_mut() {
                *v -= mean;
            }
            let variance = row.iter().fold(0.0, |acc, &d| acc + d * d) / n;
            let denom = (variance + self.config.layer_norm_eps).sqrt();
            for ((v, &w), &b) in row.iter_mut().zip(weight).zip(bias) {
                *v = (*v / denom) * w + b;
            }
        }
    }
}

/// GELU of large negative inputs and softmax of distant scores give
/// subnormal floats, which make every later multiply by them take a
/// microcode assist (several times slower). Their contribution (< 1.2e-38)
/// is far below `f32` resolution of the sums they enter, so drop them.
#[inline]
fn flush_subnormal(x: f32) -> f32 {
    if x.is_subnormal() { 0.0 } else { x }
}

/// `out = a · b`, run under [`pulp::Arch::dispatch`] so the plain loops
/// below are compiled (and auto-vectorised) for the CPU's best SIMD level.
/// Only element-wise multiplies and adds in a fixed order: the result is
/// the same on every CPU (Rust never contracts them into FMAs).
struct MatMul<'a> {
    a: &'a [f32],
    b: &'a [f32],
    out: &'a mut [f32],
    inner: usize,
    cols: usize,
    /// `b` is in strip layout (see [`pack_strips`]) instead of row-major.
    packed: bool,
}

/// Micro-kernel tile: `ROWS_TILE` rows × `COLS_TILE` columns of `out` are
/// accumulated in registers over the whole inner dimension. 6 × 8 (six
/// one-vector AVX2 accumulators) is the shape that auto-vectorises well under
/// the release profile (fat LTO); 4 × 16 spilled and ran ~2× slower.
const ROWS_TILE: usize = 6;
const COLS_TILE: usize = 8;

impl pulp::WithSimd for MatMul<'_> {
    type Output = ();

    // Must inline into pulp's target-feature context to get its SIMD level.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn with_simd<S: pulp::Simd>(self, _simd: S) {
        let Self { a, b, out, inner, cols, packed } = self;
        let rows = a.len() / inner;
        let tiled_cols = cols - cols % COLS_TILE;
        // Column strips outside, row tiles inside: a strip of `b` stays in
        // cache while every row tile uses it, so `b` streams from memory once.
        for col in (0..tiled_cols).step_by(COLS_TILE) {
            // Where column `col`'s `COLS_TILE`-wide slice of weight row `k` is: `base + k * stride`.
            let (base, stride) = if packed { (col * inner, COLS_TILE) } else { (col, cols) };
            let mut row = 0;
            while row < rows {
                let tile = Tile { a, b, inner, cols, row, col, base, stride };
                let tile_rows = (rows - row).min(ROWS_TILE);
                match tile_rows {
                    6 => tile.run::<6>(out),
                    5 => tile.run::<5>(out),
                    4 => tile.run::<4>(out),
                    3 => tile.run::<3>(out),
                    2 => tile.run::<2>(out),
                    _ => tile.run::<1>(out),
                }
                row += tile_rows;
            }
        }
        for (a_row, out_row) in a.chunks_exact(inner).zip(out.chunks_exact_mut(cols)) {
            for col in tiled_cols..cols {
                let mut acc = 0.0;
                for (k, &x) in a_row.iter().enumerate() {
                    acc += x * b[k * cols + col];
                }
                out_row[col] = acc;
            }
        }
    }
}

struct Tile<'a> {
    a: &'a [f32],
    b: &'a [f32],
    inner: usize,
    cols: usize,
    row: usize,
    col: usize,
    base: usize,
    stride: usize,
}

impl Tile<'_> {
    /// `out[row..row+R][col..col+COLS_TILE] = a[row..row+R] · b[..][col..col+COLS_TILE]`, summed in `k` order.
    // Must inline into pulp's target-feature context to get its SIMD level.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn run<const R: usize>(&self, out: &mut [f32]) {
        let Self { a, b, inner, cols, row, col, base, stride } = *self;
        let mut acc = [[0f32; COLS_TILE]; R];
        let a_rows: [&[f32]; R] = std::array::from_fn(|r| &a[(row + r) * inner..(row + r + 1) * inner]);
        for k in 0..inner {
            let w: &[f32; COLS_TILE] = b[base + k * stride..][..COLS_TILE].try_into().expect("tile width");
            for r in 0..R {
                let x = a_rows[r][k];
                for c in 0..COLS_TILE {
                    acc[r][c] += x * w[c];
                }
            }
        }
        for (r, acc_row) in acc.iter().enumerate() {
            out[(row + r) * cols + col..][..COLS_TILE].copy_from_slice(acc_row);
        }
    }
}

/// Reorder a row-major `inner × cols` matrix (`cols` a multiple of
/// `COLS_TILE`) into column strips: strip `s` holds columns
/// `COLS_TILE·s..COLS_TILE·(s+1)` of every row, row
/// after row, so the micro-kernel reads it sequentially.
fn pack_strips(matrix: &mut [f32], inner: usize, cols: usize) {
    let row_major = matrix.to_vec();
    for (strip, chunk) in matrix.chunks_exact_mut(inner * COLS_TILE).enumerate() {
        for (k, dst) in chunk.chunks_exact_mut(COLS_TILE).enumerate() {
            dst.copy_from_slice(&row_major[k * cols + strip * COLS_TILE..][..COLS_TILE]);
        }
    }
}
