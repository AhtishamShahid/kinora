//! Write the `kinora-smart` request of a deck document (its Smart slides and formulas):
//! `smart-request <deck.html> <request.json>`. Input for that crate's `resolve` example and for
//! `kinora __resolve-smart-slides`.
#![allow(clippy::unwrap_used)]

fn main() {
    let mut args = std::env::args().skip(1);
    let (html, out) = (args.next().unwrap(), args.next().unwrap());
    let html = std::fs::read_to_string(html).unwrap();
    let Some(request) = kinora_scene::layout::smart_request(&html) else {
        eprintln!("no Smart slides or formulas");
        return;
    };
    std::fs::write(out, serde_json::to_vec(&request).unwrap()).unwrap();
}
