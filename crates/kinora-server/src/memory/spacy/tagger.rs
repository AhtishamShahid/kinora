//! The `tok2vec` + `tagger` components of a spaCy pipeline (thinc
//! `MultiHashEmbed.v2` + `MaxoutWindowEncoder.v2` + `Tagger.v2`), forward
//! pass only, in `f32` like thinc's `NumpyOps`.
//!
//! Embedding: per feature column, the four rows `E[murmur3(id, seed)[k] %
//! rows]` are summed (k = 0..3, in order); the six columns are
//! concatenated and mixed by maxout (3 pieces) + layer norm. Encoder: the
//! sequence is padded with 4 zero rows on each side (`with_array(pad=4)`),
//! then 4 residual blocks of `seq2col(window 1) >> maxout >> layernorm`.
//! The tagger is a linear layer; the tag is its argmax (first maximum).

use anyhow::{Context, Result, bail, ensure};

use super::hash::hash_u64;
use super::msgpack::{self, Value};

struct HashEmbed {
    rows: usize,
    seed: u32,
    table: Vec<f32>,
}

/// Maxout + layer norm with weights `W[o][p][i]`.
struct MaxoutNorm {
    inputs: usize,
    pieces: usize,
    weights: Vec<f32>,
    bias: Vec<f32>,
    gain: Vec<f32>,
    shift: Vec<f32>,
}

pub struct Tagger {
    width: usize,
    embeds: Vec<HashEmbed>,
    mix: MaxoutNorm,
    blocks: Vec<MaxoutNorm>,
    pad: usize,
    out_weights: Vec<f32>,
    out_bias: Vec<f32>,
    pub labels: Vec<String>,
}

/// A small msgpack value stored as bytes inside a thinc `attrs` entry.
fn attr_int(attrs: &Value, key: &str) -> Option<i128> {
    match attrs.get(key)? {
        Value::Bin(b) => msgpack::decode(b).ok()?.as_int(),
        v => v.as_int(),
    }
}

fn dim(node: &Value, key: &str) -> Result<usize> {
    node.get("dims")
        .and_then(|d| d.get(key))
        .and_then(Value::as_u64)
        .and_then(|d| usize::try_from(d).ok())
        .with_context(|| format!("node lacks dim {key}"))
}

/// `(name, node, attrs, params)` of a thinc model node.
type Node<'a> = (&'a str, &'a Value, &'a Value, Option<&'a Value>);

/// Every node of a thinc model file.
fn nodes(model: &Value) -> Result<Vec<Node<'_>>> {
    let nodes = model.get("nodes").and_then(Value::as_list).context("model nodes")?;
    let attrs = model.get("attrs").and_then(Value::as_list).context("model attrs")?;
    let params = model.get("params").and_then(Value::as_list).context("model params")?;
    ensure!(nodes.len() == attrs.len() && nodes.len() == params.len(), "inconsistent model file");
    Ok(nodes
        .iter()
        .zip(attrs)
        .zip(params)
        .map(|((n, a), p)| {
            let name = n.get("name").and_then(Value::as_str).unwrap_or_default();
            (name, n, a, if matches!(p, Value::Nil) { None } else { Some(p) })
        })
        .collect())
}

fn param(params: Option<&Value>, name: &str, shape: &[usize]) -> Result<Vec<f32>> {
    params.and_then(|p| p.get(name)).with_context(|| format!("missing param {name}"))?.f32_array(shape)
}

impl Tagger {
    pub fn load(tok2vec: &Value, tagger: &Value, labels: Vec<String>) -> Result<Self> {
        let mut embeds = Vec::new();
        let mut maxouts = Vec::new();
        let mut norms = Vec::new();
        let mut pads = Vec::new();
        let mut columns = None;
        for (name, node, attrs, params) in nodes(tok2vec)? {
            match name {
                "hashembed" => {
                    let rows = dim(node, "nV")?;
                    let width = dim(node, "nO")?;
                    let seed = u32::try_from(attr_int(attrs, "seed").context("hashembed seed")?)?;
                    embeds.push(HashEmbed { rows, seed, table: param(params, "E", &[rows, width])? });
                }
                "maxout" => {
                    let (o, p, i) = (dim(node, "nO")?, dim(node, "nP")?, dim(node, "nI")?);
                    maxouts.push((i, p, param(params, "W", &[o, p, i])?, param(params, "b", &[o, p])?));
                }
                "layernorm" => {
                    let n = dim(node, "nI")?;
                    norms.push((param(params, "G", &[n])?, param(params, "b", &[n])?));
                }
                "extract_features" => {
                    let raw = match attrs.get("columns") {
                        Some(Value::Bin(b)) => msgpack::decode(b)?,
                        Some(v) => v.clone(),
                        None => bail!("extract_features without columns"),
                    };
                    columns = Some(
                        raw.as_list()
                            .context("columns")?
                            .iter()
                            .map(|c| c.as_str().unwrap_or_default().to_owned())
                            .collect::<Vec<_>>(),
                    );
                }
                n if n.starts_with("with_array(") => pads.push(attr_int(attrs, "pad").unwrap_or(0)),
                _ => {}
            }
        }
        ensure!(
            columns.as_deref()
                == Some(&["NORM", "PREFIX", "SUFFIX", "SHAPE", "SPACY", "IS_SPACE"].map(str::to_owned)[..]),
            "unsupported tok2vec feature columns {columns:?}"
        );
        ensure!(embeds.len() == 6 && maxouts.len() == 5 && norms.len() == 5, "unsupported tok2vec architecture");
        let width = norms[0].0.len();
        let mut layers = maxouts.into_iter().zip(norms).map(|((inputs, pieces, weights, bias), (gain, shift))| {
            MaxoutNorm { inputs, pieces, weights, bias, gain, shift }
        });
        let mix = layers.next().context("mix layer")?;
        ensure!(mix.inputs == width * 6, "embedding mix width");
        let blocks: Vec<MaxoutNorm> = layers.collect();
        ensure!(blocks.iter().all(|b| b.inputs == width * 3 && b.gain.len() == width), "encoder width");
        // with_array pads: the embedding stages use 0, the encoder its window depth.
        let pad = usize::try_from(pads.iter().copied().max().unwrap_or(0))?;

        let (mut out_weights, mut out_bias) = (None, None);
        for (name, node, _, params) in nodes(tagger)? {
            if name == "softmax" {
                let (o, i) = (dim(node, "nO")?, dim(node, "nI")?);
                ensure!(i == width && o == labels.len(), "tagger output shape");
                out_weights = Some(param(params, "W", &[o, i])?);
                out_bias = Some(param(params, "b", &[o])?);
            }
        }
        Ok(Self {
            width,
            embeds,
            mix,
            blocks,
            pad,
            out_weights: out_weights.context("tagger softmax weights")?,
            out_bias: out_bias.context("tagger softmax bias")?,
            labels,
        })
    }

    /// Tag indices for tokens with feature ids `[NORM, PREFIX, SUFFIX, SHAPE, SPACY, IS_SPACE]`.
    pub fn tag(&self, features: &[[u64; 6]]) -> Vec<usize> {
        let n = features.len();
        if n == 0 {
            return Vec::new();
        }
        let w = self.width;
        let mut embedded = vec![0f32; n * w * 6];
        for (row, feats) in embedded.chunks_exact_mut(w * 6).zip(features) {
            for ((embed, &id), out) in self.embeds.iter().zip(feats).zip(row.chunks_exact_mut(w)) {
                for key in hash_u64(id, embed.seed) {
                    let r = usize::try_from(key).unwrap_or(0) % embed.rows;
                    for (o, &e) in out.iter_mut().zip(&embed.table[r * w..(r + 1) * w]) {
                        *o += e;
                    }
                }
            }
        }
        let mixed = self.mix.forward(&embedded, w);
        let rows = n + 2 * self.pad;
        let mut x = vec![0f32; rows * w];
        x[self.pad * w..(self.pad + n) * w].copy_from_slice(&mixed);
        let mut window = vec![0f32; rows * w * 3];
        for block in &self.blocks {
            window.fill(0.0);
            for r in 0..rows {
                let dst = &mut window[r * 3 * w..(r + 1) * 3 * w];
                if r > 0 {
                    dst[..w].copy_from_slice(&x[(r - 1) * w..r * w]);
                }
                dst[w..2 * w].copy_from_slice(&x[r * w..(r + 1) * w]);
                if r + 1 < rows {
                    dst[2 * w..].copy_from_slice(&x[(r + 1) * w..(r + 2) * w]);
                }
            }
            let y = block.forward(&window, w);
            for (a, b) in x.iter_mut().zip(&y) {
                *a += b;
            }
        }
        let labels = self.labels.len();
        x[self.pad * w..(self.pad + n) * w]
            .chunks_exact(w)
            .map(|h| {
                let mut best = 0;
                let mut best_score = f32::NEG_INFINITY;
                for l in 0..labels {
                    let score = dot(h, &self.out_weights[l * w..(l + 1) * w]) + self.out_bias[l];
                    if score > best_score {
                        best = l;
                        best_score = score;
                    }
                }
                best
            })
            .collect()
    }
}

impl MaxoutNorm {
    /// Rows of `x` (`inputs` wide) to rows of `out_width`.
    #[allow(clippy::many_single_char_names)] // the maths notation of thinc's maxout
    fn forward(&self, x: &[f32], out_width: usize) -> Vec<f32> {
        let (i, p) = (self.inputs, self.pieces);
        let mut out = vec![0f32; x.len() / i * out_width];
        for (xr, yr) in x.chunks_exact(i).zip(out.chunks_exact_mut(out_width)) {
            for (o, y) in yr.iter_mut().enumerate() {
                let mut best = f32::NEG_INFINITY;
                for piece in 0..p {
                    let k = o * p + piece;
                    let v = dot(xr, &self.weights[k * i..(k + 1) * i]) + self.bias[k];
                    if v > best {
                        best = v;
                    }
                }
                *y = best;
            }
            // thinc LayerNorm: (x - mean) * (var + 1e-8)^-0.5 * G + b
            #[allow(clippy::cast_precision_loss)] // layer width
            let n = out_width as f32;
            let mean = yr.iter().sum::<f32>() / n;
            let var = yr.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n + 1e-8;
            let scale = var.powf(-0.5);
            for ((v, g), b) in yr.iter_mut().zip(&self.gain).zip(&self.shift) {
                *v = (*v - mean) * scale * g + b;
            }
        }
        out
    }
}

/// Dot product with eight independent partial sums (vectorisable).
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let mut ca = a.chunks_exact(8);
    let mut cb = b.chunks_exact(8);
    for (x, y) in (&mut ca).zip(&mut cb) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let mut sum = ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for (x, y) in ca.remainder().iter().zip(cb.remainder()) {
        sum += x * y;
    }
    sum
}
