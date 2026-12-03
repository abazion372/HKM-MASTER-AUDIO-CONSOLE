#[path = "../../src-native/src/engine/mod.rs"]
pub mod engine;

fn main() {
    let e = engine::NativeEngine::new();
    let _ = e.status();
}
