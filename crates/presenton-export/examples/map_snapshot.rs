//! Print the presentation model the mapper produces for a snapshot file.
//!
//! `cargo run -p presenton-export --example map_snapshot -- <file.snapshot.json>`

fn main() {
    let path = std::env::args().nth(1).expect("usage: map_snapshot <file.snapshot.json>");
    let text = std::fs::read_to_string(&path).expect("read snapshot");
    let deck: presenton_export::DeckSnapshot = serde_json::from_str(&text).expect("parse snapshot");
    let mapped = presenton_export::map_deck(&deck, &presenton_export::MapOptions::default());
    println!("{}", serde_json::to_string_pretty(&mapped.model).expect("json"));
    for r in &mapped.rasters {
        eprintln!("raster {} node {} {:?} {:?}", r.key, r.node, r.clip, r.mode);
    }
}
