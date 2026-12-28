fn main() {
    // The only calls web content can be allowed to make (`window::open`); without this list Tauri
    // allows every command of the app to its own pages.
    let manifest = tauri_build::AppManifest::new().commands(&["export_presentation", "zoom"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest)).expect("tauri.conf.json");
}
