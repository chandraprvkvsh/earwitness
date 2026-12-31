#[path = "src/names.rs"]
mod names;

fn main() {
    println!("cargo:rerun-if-changed=../ui/dist");
    // Listing the commands makes each of them need a permission in capabilities/main.json.
    let commands = tauri_build::AppManifest::new().commands(names::COMMANDS);
    let attributes = tauri_build::Attributes::new().app_manifest(commands);
    tauri_build::try_build(attributes).expect("the app's configuration is right");
}
