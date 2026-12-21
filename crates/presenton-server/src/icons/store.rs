//! The icon vector store: names plus one unit-length embedding per icon,
//! searched by cosine similarity like `FastembedVectorstore.search`.
//!
//! Binary format (`data/icons/icons-vectorstore.bin`, all little-endian):
//!
//! | offset | size            | content                                      |
//! |--------|-----------------|----------------------------------------------|
//! | 0      | 4               | magic `PIVS`                                 |
//! | 4      | 4               | `u32` format version (1)                     |
//! | 8      | 4               | `u32` count `n`                              |
//! | 12     | 4               | `u32` dimension `d`                          |
//! | 16     | `4·n·d`         | `f32` row-major matrix, rows in JSON order   |
//! | …      | rest            | `n` names: `u16` byte length + UTF-8 bytes   |
//!
//! The rows are the exact `float32` values of upstream
//! `assets/icons-vectorstore.json`; a name is the part of its key before
//! `||` (the tags after it are never used for search results). The order is
//! the JSON order, which is also the tie order.

use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

const MAGIC: &[u8; 4] = b"PIVS";
const VERSION: u32 = 1;
const HEADER: usize = 16;

pub struct VectorStore {
    names: Vec<Box<str>>,
    dim: usize,
    matrix: Vec<f32>,
    /// Row norms (≈ 1, but the cosine divides by them like upstream).
    norms: Vec<f64>,
}

impl VectorStore {
    /// Build from `(name, embedding)` rows; every embedding must have the same length.
    pub fn from_rows<N: AsRef<str>>(rows: impl IntoIterator<Item = (N, Vec<f32>)>) -> Result<Self> {
        let mut names = Vec::new();
        let mut matrix = Vec::new();
        let mut dim = None;
        for (name, row) in rows {
            let name = name.as_ref();
            let name = name.split_once("||").map_or(name, |(n, _)| n);
            ensure!(u16::try_from(name.len()).is_ok(), "name too long: {name}");
            ensure!(*dim.get_or_insert(row.len()) == row.len(), "row {name} has {} values", row.len());
            names.push(Box::from(name));
            matrix.extend_from_slice(&row);
        }
        let dim = dim.unwrap_or(0);
        Ok(Self::new(names, dim, matrix))
    }

    fn new(names: Vec<Box<str>>, dim: usize, matrix: Vec<f32>) -> Self {
        let norms = if dim == 0 {
            vec![0.0; names.len()]
        } else {
            matrix
                .chunks_exact(dim)
                .map(|row| row.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>().sqrt())
                .collect()
        };
        Self { names, dim, matrix, norms }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Self::from_bytes(&bytes).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let u32_at = |at: usize| -> Result<usize> {
            let raw = bytes.get(at..at + 4).context("truncated header")?;
            Ok(usize::try_from(u32::from_le_bytes(raw.try_into()?))?)
        };
        ensure!(bytes.get(..4) == Some(MAGIC.as_slice()), "not an icon vector store");
        ensure!(u32_at(4)? == VERSION as usize, "unsupported vector store version {}", u32_at(4)?);
        let count = u32_at(8)?;
        let dim = u32_at(12)?;
        let matrix_len = count.checked_mul(dim).and_then(|n| n.checked_mul(4)).context("matrix size overflow")?;
        let matrix_bytes = bytes.get(HEADER..HEADER + matrix_len).context("truncated matrix")?;
        let matrix = matrix_bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let mut rest = &bytes[HEADER + matrix_len..];
        let mut names = Vec::with_capacity(count);
        for _ in 0..count {
            let (len, tail) = rest.split_first_chunk::<2>().context("truncated names")?;
            let len = usize::from(u16::from_le_bytes(*len));
            let name = tail.get(..len).context("truncated name")?;
            names.push(Box::from(std::str::from_utf8(name)?));
            rest = &tail[len..];
        }
        if !rest.is_empty() {
            bail!("{} trailing bytes", rest.len());
        }
        Ok(Self::new(names, dim, matrix))
    }

    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.matrix.len() * 4 + self.names.len() * 24);
        out.extend_from_slice(MAGIC);
        for n in [VERSION as usize, self.names.len(), self.dim] {
            out.extend_from_slice(&u32::try_from(n).expect("vector store dimensions fit u32").to_le_bytes());
        }
        for x in &self.matrix {
            out.extend_from_slice(&x.to_le_bytes());
        }
        for name in &self.names {
            out.extend_from_slice(&u16::try_from(name.len()).expect("checked in from_rows").to_le_bytes());
            out.extend_from_slice(name.as_bytes());
        }
        out
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    #[must_use]
    pub fn dim(&self) -> usize {
        self.dim
    }

    #[must_use]
    pub fn name(&self, index: usize) -> &str {
        &self.names[index]
    }

    #[must_use]
    pub fn row(&self, index: usize) -> &[f32] {
        &self.matrix[index * self.dim..(index + 1) * self.dim]
    }

    /// The `k` most similar rows to `query`, best first, as `(index, cosine)`.
    ///
    /// Mirrors `FastembedVectorstore.search`: cosine similarity (0 when a
    /// norm is 0), descending, at most `min(k, len)` rows. Upstream sorts
    /// `float32` scores with numpy's unstable `argsort`; this computes the
    /// scores in `f64` and breaks exact ties by store order (the stored
    /// vectors are all distinct, so exact ties do not occur in practice).
    #[must_use]
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(usize, f32)> {
        if k == 0 || self.is_empty() || query.len() != self.dim {
            return Vec::new();
        }
        let query_norm = query.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>().sqrt();
        let scores: Vec<f64> = self
            .matrix
            .chunks_exact(self.dim)
            .zip(&self.norms)
            .map(|(row, &norm)| {
                let denom = norm * query_norm;
                if denom == 0.0 {
                    return 0.0;
                }
                row.iter().zip(query).map(|(&a, &b)| f64::from(a) * f64::from(b)).sum::<f64>() / denom
            })
            .collect();
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
        order.truncate(k);
        #[allow(clippy::cast_possible_truncation)] // upstream reports float32 scores
        order.into_iter().map(|i| (i, scores[i] as f32)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> VectorStore {
        VectorStore::from_rows([
            ("a-bold||x,y", vec![1.0, 0.0]),
            ("b-bold||", vec![0.0, 1.0]),
            ("c-bold", vec![0.6, 0.8]),
            ("zero", vec![0.0, 0.0]),
        ])
        .expect("rows")
    }

    #[test]
    fn round_trip() {
        let store = sample();
        let back = VectorStore::from_bytes(&store.to_bytes()).expect("parse");
        assert_eq!(back.len(), 4);
        assert_eq!(back.dim(), 2);
        assert_eq!(back.name(0), "a-bold");
        assert_eq!(back.row(2), [0.6, 0.8]);
        assert!(VectorStore::from_bytes(&store.to_bytes()[..30]).is_err());
        assert!(VectorStore::from_bytes(b"nope").is_err());
    }

    #[test]
    fn search_orders_by_cosine() {
        let store = sample();
        let hits: Vec<usize> = store.search(&[2.0, 2.0], 10).into_iter().map(|(i, _)| i).collect();
        assert_eq!(hits, [2, 0, 1, 3]);
        assert_eq!(store.search(&[2.0, 2.0], 1)[0].0, 2);
        assert!(store.search(&[1.0, 0.0], 0).is_empty());
        // Zero query: every score is 0, store order.
        let hits: Vec<usize> = store.search(&[0.0, 0.0], 4).into_iter().map(|(i, _)| i).collect();
        assert_eq!(hits, [0, 1, 2, 3]);
    }
}
