mod app;
mod audio;
mod bingo;
mod deal;
mod link;
mod marker;
mod peer;
mod platform;
mod protocol;
mod roster;
mod scene;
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
    ui::install_pull_guard();
    ui::install_opening_skip();
}
