//! The embedded replacement for mem0's local Qdrant collection: one SQLite
//! file with the points (id, scope, payload, dense vector, BM25 sparse
//! vector) and the BM25 document frequencies, searched by brute force.
//!
//! Brute force is what Qdrant's local mode does too (numpy over every
//! point), so results are the same: dense scores are cosine similarities
//! of the normalised vectors; ranking is score descending with ties in
//! reverse insertion order (`np.argsort(scores)[::-1]`); sparse scores are
//! dot products with the IDF-rescored query (IDF over the whole
//! collection, as Qdrant counts it), points without a common term left out.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};

use super::bm25::{self, Sparse};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS memory_points (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    collection TEXT NOT NULL,
    id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    vector BLOB NOT NULL,
    sparse BLOB
);
CREATE INDEX IF NOT EXISTS memory_points_scope ON memory_points (collection, user_id);
CREATE TABLE IF NOT EXISTS memory_bm25_df (
    collection TEXT NOT NULL,
    token INTEGER NOT NULL,
    df INTEGER NOT NULL,
    PRIMARY KEY (collection, token)
);
";

pub struct Store {
    pool: SqlitePool,
    collection: String,
}

/// A stored point as search and listing return it.
#[derive(Debug, Clone)]
pub struct Point {
    pub seq: i64,
    pub id: String,
    pub payload: Value,
    pub score: f32,
}

fn vector_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn vector_from(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn sparse_bytes(s: &Sparse) -> Vec<u8> {
    s.iter().flat_map(|(i, w)| i.to_le_bytes().into_iter().chain(w.to_le_bytes())).collect()
}

fn sparse_from(b: &[u8]) -> Sparse {
    b.chunks_exact(12)
        .map(|c| (u32::from_le_bytes([c[0], c[1], c[2], c[3]]), f64::from_le_bytes(c[4..12].try_into().expect("8 bytes"))))
        .collect()
}

/// Qdrant normalises cosine vectors on insert (norm in `f32`; left as is
/// when the norm is below `f32::EPSILON`).
fn normalized(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON { v.iter().map(|x| x / norm).collect() } else { v.to_vec() }
}

/// Rank `(seq, score)` pairs like `np.argsort(scores)[::-1]` over points in
/// insertion order: score descending, ties latest first.
fn rank(points: &mut [(i64, f32)]) {
    points.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.0.cmp(&a.0)));
}

impl Store {
    pub async fn open(path: &Path, collection: &str) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new().max_connections(2).connect_with(opts).await?;
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        Ok(Self { pool, collection: collection.to_owned() })
    }

    /// Insert one point; its sparse vector (if any) adds to the document frequencies.
    pub async fn insert(&self, id: &str, user_id: &str, payload: &Value, vector: &[f32], sparse: Option<&Sparse>) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO memory_points (collection, id, user_id, payload, vector, sparse) VALUES (?, ?, ?, ?, ?, ?)")
            .bind(&self.collection)
            .bind(id)
            .bind(user_id)
            .bind(payload.to_string())
            .bind(vector_bytes(&normalized(vector)))
            .bind(sparse.map(sparse_bytes))
            .execute(&mut *tx)
            .await?;
        for (token, _) in sparse.into_iter().flatten() {
            sqlx::query(
                "INSERT INTO memory_bm25_df (collection, token, df) VALUES (?, ?, 1)
                 ON CONFLICT (collection, token) DO UPDATE SET df = df + 1",
            )
            .bind(&self.collection)
            .bind(i64::from(*token))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn scope_rows(&self, user_id: &str) -> Result<Vec<sqlx::sqlite::SqliteRow>> {
        Ok(sqlx::query("SELECT seq, id, payload, vector, sparse FROM memory_points WHERE collection = ? AND user_id = ? ORDER BY seq")
            .bind(&self.collection)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Dense search within `user_id`: the `limit` best points.
    pub async fn search(&self, user_id: &str, query: &[f32], limit: usize) -> Result<Vec<Point>> {
        let q = normalized(query);
        let rows = self.scope_rows(user_id).await?;
        let mut scored: Vec<(i64, f32)> = Vec::with_capacity(rows.len());
        for row in &rows {
            let v = vector_from(row.get::<Vec<u8>, _>("vector").as_slice());
            scored.push((row.get("seq"), v.iter().zip(&q).map(|(a, b)| a * b).sum()));
        }
        rank(&mut scored);
        scored.truncate(limit);
        Ok(Self::points(&rows, &scored))
    }

    /// BM25 keyword search within `user_id`: points sharing a term with
    /// `query` (document weights), best `limit` by IDF-weighted dot product.
    pub async fn keyword_search(&self, user_id: &str, query: &Sparse, limit: usize) -> Result<Vec<Point>> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory_points WHERE collection = ?")
            .bind(&self.collection)
            .fetch_one(&self.pool)
            .await?;
        let mut weighted: Vec<(u32, f64)> = Vec::with_capacity(query.len());
        for &(token, w) in query {
            let df: Option<i64> = sqlx::query_scalar("SELECT df FROM memory_bm25_df WHERE collection = ? AND token = ?")
                .bind(&self.collection)
                .bind(i64::from(token))
                .fetch_optional(&self.pool)
                .await?;
            let df = u64::try_from(df.unwrap_or(0)).unwrap_or(0);
            weighted.push((token, w * bm25::idf(df, u64::try_from(n).unwrap_or(0))));
        }
        let rows = self.scope_rows(user_id).await?;
        let mut scored: Vec<(i64, f32)> = Vec::new();
        for row in &rows {
            let Some(sparse) = row.get::<Option<Vec<u8>>, _>("sparse") else { continue };
            if let Some(score) = bm25::dot(&weighted, &sparse_from(&sparse)) {
                scored.push((row.get("seq"), score));
            }
        }
        rank(&mut scored);
        scored.truncate(limit);
        Ok(Self::points(&rows, &scored))
    }

    fn points(rows: &[sqlx::sqlite::SqliteRow], scored: &[(i64, f32)]) -> Vec<Point> {
        scored
            .iter()
            .filter_map(|&(seq, score)| {
                let row = rows.iter().find(|r| r.get::<i64, _>("seq") == seq)?;
                Some(Point {
                    seq,
                    id: row.get("id"),
                    payload: serde_json::from_str(row.get::<&str, _>("payload")).unwrap_or(Value::Null),
                    score,
                })
            })
            .collect()
    }

    /// Qdrant `scroll`: points of `user_id` in id order, at most `limit`.
    pub async fn list(&self, user_id: &str, limit: usize) -> Result<Vec<Point>> {
        let rows = self.scope_rows(user_id).await?;
        let mut points = Self::points(&rows, &rows.iter().map(|r| (r.get::<i64, _>("seq"), 0.0)).collect::<Vec<_>>());
        points.sort_by(|a, b| a.id.cmp(&b.id));
        points.truncate(limit);
        Ok(points)
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }
}
