mod app;
mod audio;
mod bingo;
mod peer;
mod protocol;
mod ui;

use std::panic;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() {
    panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("WASM panic: {}", info)));
    }));
    app::init_app();
    ui::render();
}
