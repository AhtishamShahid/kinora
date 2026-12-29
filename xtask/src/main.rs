//! Developer tasks: `cargo xtask <command>`.

use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde::Deserialize;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Summarise parity coverage from `parity/parity.toml`.
    Parity {
        /// Fail if any item has no test attached.
        #[arg(long)]
        strict: bool,
    },
}

#[derive(Deserialize)]
struct Inventory {
    item: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    id: String,
    area: String,
    #[serde(default)]
    status: Status,
    #[serde(default)]
    tests: Vec<String>,
}

#[derive(Deserialize, Default, PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    #[default]
    Todo,
    Ported,
    Dropped,
    Verified,
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Parity { strict } => parity(strict),
    }
}

fn parity(strict: bool) -> Result<()> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../parity/parity.toml");
    let raw = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let inv: Inventory = toml::from_str(&raw)?;

    let mut by_area: BTreeMap<&str, BTreeMap<Status, usize>> = BTreeMap::new();
    for it in &inv.item {
        *by_area.entry(&it.area).or_default().entry(it.status).or_default() += 1;
    }
    println!("{:<14} {:>6} {:>8} {:>7} {:>9} {:>6}", "area", "todo", "dropped", "ported", "verified", "total");
    for (area, counts) in &by_area {
        let get = |s| counts.get(&s).copied().unwrap_or(0);
        let total: usize = counts.values().sum();
        println!(
            "{area:<14} {:>6} {:>8} {:>7} {:>9} {total:>6}",
            get(Status::Todo), get(Status::Dropped), get(Status::Ported), get(Status::Verified)
        );
    }
    println!("total items: {}", inv.item.len());

    let untested: Vec<_> = inv.item.iter().filter(|i| i.tests.is_empty() && i.status != Status::Dropped).map(|i| i.id.as_str()).collect();
    if strict && !untested.is_empty() {
        bail!("{} items have no tests attached (first: {})", untested.len(), untested[0]);
    }
    Ok(())
}
