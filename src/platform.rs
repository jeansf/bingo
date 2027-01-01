//! Recursos opcionais do navegador, todos com detecção: a ausência de um deles nunca quebra o jogo.

use js_sys::{Function, Object, Promise, Reflect};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

thread_local! {
    static WAKE_LOCK: RefCell<Option<JsValue>> = const { RefCell::new(None) };
}

fn get(target: &JsValue, name: &str) -> Option<JsValue> {
    Reflect::get(target, &JsValue::from_str(name))
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null())
}

fn navigator() -> Option<JsValue> {
    get(web_sys::window()?.as_ref(), "navigator")
}

fn call1(target: &JsValue, name: &str, arg: &JsValue) -> Option<JsValue> {
    get(target, name)?.dyn_into::<Function>().ok()?.call1(target, arg).ok()
}

/// Roda `ok`/`err` quando a promise resolver; rejeições nunca viram "unhandled rejection".
fn on_settled(promise: JsValue, ok: impl FnOnce(JsValue) + 'static, err: impl FnOnce() + 'static) {
    let Ok(promise) = promise.dyn_into::<Promise>() else {
        return;
    };
    let ok = Closure::once_into_js(ok);
    let err = Closure::once_into_js(move |_: JsValue| err());
    if let Some(then) = get(&promise, "then").and_then(|f| f.dyn_into::<Function>().ok()) {
        let _ = then.call2(&promise, &ok, &err);
    }
}

pub fn is_browser_online() -> bool {
    navigator()
        .and_then(|n| get(&n, "onLine"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

pub fn prefers_reduced_motion() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten())
        .map(|m| m.matches())
        .unwrap_or(false)
}

/// Largura a partir da qual globo, cartela e jogadores cabem lado a lado, sem abas.
fn wide_query() -> Option<web_sys::MediaQueryList> {
    web_sys::window()?.match_media("(min-width: 1024px)").ok()?
}

pub fn is_wide() -> bool {
    wide_query().is_some_and(|m| m.matches())
}

/// Chama `f` quando a janela cruza a largura de [`is_wide`]. Vale pela vida da página.
pub fn on_wide_change(f: impl FnMut() + 'static) {
    if let Some(query) = wide_query() {
        let cb = Closure::wrap(Box::new(f) as Box<dyn FnMut()>);
        query.set_onchange(Some(cb.as_ref().unchecked_ref()));
        cb.forget();
        // Sem referência o navegador pode coletar o objeto e parar de avisar.
        std::mem::forget(query);
    }
}

/// Mantém a tela acesa durante a partida: celular que apaga a tela congela a aba e derruba o P2P.
/// O navegador solta a trava sozinho quando a aba é escondida, então pedimos de novo ao voltar.
pub fn keep_screen_awake() {
    let held = WAKE_LOCK.with(|w| {
        w.borrow()
            .as_ref()
            .is_some_and(|s| get(s, "released").and_then(|v| v.as_bool()) == Some(false))
    });
    if held {
        return;
    }
    let request = navigator()
        .and_then(|n| get(&n, "wakeLock"))
        .and_then(|lock| call1(&lock, "request", &JsValue::from_str("screen")));
    if let Some(promise) = request {
        on_settled(
            promise,
            |sentinel| WAKE_LOCK.with(|w| *w.borrow_mut() = Some(sentinel)),
            || {},
        );
    }
}

pub fn release_screen() {
    if let Some(sentinel) = WAKE_LOCK.with(|w| w.borrow_mut().take()) {
        if let Some(promise) = call1(&sentinel, "release", &JsValue::UNDEFINED) {
            on_settled(promise, |_| {}, || {});
        }
    }
}

/// Copia e avisa se deu certo. Em páginas sem HTTPS `navigator.clipboard` não existe.
pub fn copy_text(text: &str, done: impl FnOnce(bool) + 'static) {
    let promise = navigator()
        .and_then(|n| get(&n, "clipboard"))
        .and_then(|c| call1(&c, "writeText", &JsValue::from_str(text)));
    let Some(promise) = promise else {
        // Assíncrono como o caminho normal: quem chama pode estar com o App emprestado.
        crate::app::schedule_timeout(0, move || done(false));
        return;
    };
    let done = std::rc::Rc::new(RefCell::new(Some(done)));
    let done_err = done.clone();
    on_settled(
        promise,
        move |_| {
            if let Some(f) = done.borrow_mut().take() {
                f(true);
            }
        },
        move || {
            if let Some(f) = done_err.borrow_mut().take() {
                f(false);
            }
        },
    );
}

pub fn can_share() -> bool {
    navigator().and_then(|n| get(&n, "share")).is_some()
}

/// Abre a folha de compartilhamento nativa (WhatsApp, AirDrop…).
pub fn share_link(title: &str, text: &str, url: &str) {
    let Some(nav) = navigator() else {
        return;
    };
    let data = Object::new();
    for (k, v) in [("title", title), ("text", text), ("url", url)] {
        let _ = Reflect::set(&data, &JsValue::from_str(k), &JsValue::from_str(v));
    }
    if let Some(promise) = call1(&nav, "share", &data) {
        on_settled(promise, |_| {}, || {});
    }
}

const CLIENT_ID_KEY: &str = "bingo_wasm_client_id";

fn session_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.session_storage().ok()?
}

/// Id desta aba, estável entre recarregamentos. `preferred` vem de uma sessão salva que
/// está sendo retomada em outra aba.
pub fn client_id(preferred: Option<String>) -> String {
    let stored = session_storage()
        .and_then(|s| s.get_item(CLIENT_ID_KEY).ok().flatten())
        .filter(|s| !s.is_empty());
    let id = stored
        .or(preferred.filter(|s| !s.is_empty()))
        .unwrap_or_else(|| {
            let part = || format!("{:08x}", (js_sys::Math::random() * 4_294_967_295.0) as u32);
            [part(), part(), part()].concat()
        });
    if let Some(s) = session_storage() {
        let _ = s.set_item(CLIENT_ID_KEY, &id);
    }
    id
}
