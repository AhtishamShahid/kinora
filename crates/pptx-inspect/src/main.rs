use std::{fs::File, io::BufReader, path::PathBuf};

use anyhow::{Context, Result};
use clap::Parser;

/// Print a normalised JSON description of a .pptx file.
#[derive(Parser)]
struct Args {
    file: PathBuf,
    /// Omit the package part list (keeps goldens focused on content).
    #[arg(long)]
    no_parts: bool,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let f = File::open(&args.file).with_context(|| format!("opening {}", args.file.display()))?;
    let mut v = pptx_inspect::inspect(BufReader::new(f))?;
    if args.no_parts
        && let Some(o) = v.as_object_mut()
    {
        o.remove("parts");
    }
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
