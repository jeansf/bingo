use js_sys::{Array, Function, Object, Reflect};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

pub const ROOM_PREFIX: &str = "brbingo-v1-";

pub fn room_code_to_peer_id(code: &str) -> String {
    format!("{}{}", ROOM_PREFIX, code.trim().to_uppercase())
}

#[derive(Default)]
pub struct PeerBridge {
    peer: Option<JsValue>,
    connections: HashMap<String, JsValue>,
    peer_gen: Rc<Cell<u64>>,
    next_conn_id: u64,
    active_conn_ids: Rc<RefCell<HashMap<String, u64>>>,
    _closures: Vec<Closure<dyn FnMut(JsValue)>>,
    _void_closures: Vec<Closure<dyn FnMut()>>,
}

impl PeerBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn destroy(&mut self) {
        self.peer_gen.set(self.peer_gen.get().wrapping_add(1));
        self.active_conn_ids.borrow_mut().clear();
        for (_, conn) in self.connections.drain() {
            call_method0(&conn, "close");
        }
        if let Some(peer) = self.peer.take() {
            call_method0(&peer, "destroy");
        }
        self._closures.clear();
        self._void_closures.clear();
    }

    pub fn start_peer<FOpen, FConn, FDisc, FErr>(
        &mut self,
        custom_id: Option<&str>,
        on_open: FOpen,
        on_connection: FConn,
        on_disconnected: FDisc,
        on_error: FErr,
    ) -> Result<(), String>
    where
        FOpen: FnMut(String) + 'static,
        FConn: FnMut(JsValue) + 'static,
        FDisc: FnMut() + 'static,
        FErr: FnMut(String, String) + 'static,
    {
        self.destroy();
        let cur_peer_gen = self.peer_gen.get();

        let window = web_sys::window().ok_or("Window indisponível")?;
        let peer_ctor = Reflect::get(&window, &JsValue::from_str("Peer"))
            .map_err(|_| "PeerJS não carregado")?;
        let ctor_fn: Function = peer_ctor
            .dyn_into()
            .map_err(|_| "Construtor PeerJS inválido")?;

        let opts = build_peer_options()?;
        let args = Array::new();
        if let Some(id) = custom_id {
            args.push(&JsValue::from_str(id));
        }
        args.push(&opts);

        let peer = Reflect::construct(&ctor_fn, &args)
            .map_err(|e| format!("Falha ao inicializar PeerJS: {:?}", e))?;

        let mut on_open_cb = on_open;
        let gen_open = self.peer_gen.clone();
        let open_closure = Closure::wrap(Box::new(move |id_val: JsValue| {
            if gen_open.get() != cur_peer_gen {
                return;
            }
            let id = id_val.as_string().unwrap_or_default();
            on_open_cb(id);
        }) as Box<dyn FnMut(JsValue)>);
        register_on(&peer, "open", open_closure.as_ref().unchecked_ref());
        self._closures.push(open_closure);

        let mut on_conn_cb = on_connection;
        let gen_conn = self.peer_gen.clone();
        let conn_closure = Closure::wrap(Box::new(move |conn: JsValue| {
            if gen_conn.get() != cur_peer_gen {
                return;
            }
            on_conn_cb(conn);
        }) as Box<dyn FnMut(JsValue)>);
        register_on(&peer, "connection", conn_closure.as_ref().unchecked_ref());
        self._closures.push(conn_closure);

        let mut on_disc_cb = on_disconnected;
        let gen_disc = self.peer_gen.clone();
        let disc_closure = Closure::wrap(Box::new(move || {
            if gen_disc.get() != cur_peer_gen {
                return;
            }
            on_disc_cb();
        }) as Box<dyn FnMut()>);
        register_on(&peer, "disconnected", disc_closure.as_ref().unchecked_ref());
        self._void_closures.push(disc_closure);

        let mut on_err_cb = on_error;
        let gen_err = self.peer_gen.clone();
        let err_closure = Closure::wrap(Box::new(move |err: JsValue| {
            if gen_err.get() != cur_peer_gen {
                return;
            }
            let err_type = Reflect::get(&err, &JsValue::from_str("type"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| "unknown".to_string());
            let err_msg = Reflect::get(&err, &JsValue::from_str("message"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| "Erro de conexão PeerJS".to_string());
            on_err_cb(err_type, err_msg);
        }) as Box<dyn FnMut(JsValue)>);
        register_on(&peer, "error", err_closure.as_ref().unchecked_ref());
        self._closures.push(err_closure);

        self.peer = Some(peer);
        Ok(())
    }

    pub fn is_active(&self) -> bool {
        let Some(peer) = self.peer.as_ref() else {
            return false;
        };
        let destroyed = Reflect::get(peer, &JsValue::from_str("destroyed"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        !destroyed
    }

    pub fn is_disconnected(&self) -> bool {
        let Some(peer) = self.peer.as_ref() else {
            return true;
        };
        Reflect::get(peer, &JsValue::from_str("disconnected"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    pub fn reconnect_if_disconnected(&self) -> bool {
        let Some(peer) = self.peer.as_ref() else {
            return false;
        };
        let destroyed = Reflect::get(peer, &JsValue::from_str("destroyed"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let disconnected = Reflect::get(peer, &JsValue::from_str("disconnected"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !destroyed && disconnected {
            call_method0(peer, "reconnect");
            true
        } else {
            false
        }
    }

    pub fn connect_to(&mut self, target_peer_id: &str) -> Result<JsValue, String> {
        let Some(peer) = self.peer.as_ref() else {
            return Err("PeerJS não está ativo".to_string());
        };
        let connect_fn = Reflect::get(peer, &JsValue::from_str("connect"))
            .map_err(|_| "Método connect não encontrado")?;
        let connect_fn: Function = connect_fn
            .dyn_into()
            .map_err(|_| "Método connect inválido")?;

        let opts = Object::new();
        let _ = Reflect::set(&opts, &JsValue::from_str("reliable"), &JsValue::TRUE);

        let conn = connect_fn
            .call2(peer, &JsValue::from_str(target_peer_id), &opts)
            .map_err(|e| format!("Falha ao conectar à sala: {:?}", e))?;
        Ok(conn)
    }

    pub fn attach_connection_handlers<FOpen, FData, FClose, FErr>(
        &mut self,
        key: String,
        conn: JsValue,
        on_open: FOpen,
        on_data: FData,
        on_close: FClose,
        on_error: FErr,
    ) where
        FOpen: FnMut(String) + 'static,
        FData: FnMut(String, String) + 'static,
        FClose: FnMut(String) + 'static,
        FErr: FnMut(String, String) + 'static,
    {
        self.next_conn_id += 1;
        let conn_id = self.next_conn_id;
        self.active_conn_ids
            .borrow_mut()
            .insert(key.clone(), conn_id);

        if let Some(old_conn) = self.connections.insert(key.clone(), conn.clone()) {
            call_method0(&old_conn, "close");
        }

        let key_open = key.clone();
        let ids_open = self.active_conn_ids.clone();
        let mut on_open_cb = on_open;
        let open_cb = Closure::wrap(Box::new(move || {
            if ids_open.borrow().get(&key_open).copied() != Some(conn_id) {
                return;
            }
            on_open_cb(key_open.clone());
        }) as Box<dyn FnMut()>);
        register_on(&conn, "open", open_cb.as_ref().unchecked_ref());
        self._void_closures.push(open_cb);

        let key_data = key.clone();
        let ids_data = self.active_conn_ids.clone();
        let mut on_data_cb = on_data;
        let data_cb = Closure::wrap(Box::new(move |val: JsValue| {
            if ids_data.borrow().get(&key_data).copied() != Some(conn_id) {
                return;
            }
            if let Some(s) = val.as_string() {
                on_data_cb(key_data.clone(), s);
            } else if let Ok(json_str) = js_sys::JSON::stringify(&val) {
                if let Some(s) = json_str.as_string() {
                    on_data_cb(key_data.clone(), s);
                }
            }
        }) as Box<dyn FnMut(JsValue)>);
        register_on(&conn, "data", data_cb.as_ref().unchecked_ref());
        self._closures.push(data_cb);

        let key_close = key.clone();
        let ids_close = self.active_conn_ids.clone();
        let mut on_close_cb = on_close;
        let close_cb = Closure::wrap(Box::new(move || {
            if ids_close.borrow().get(&key_close).copied() != Some(conn_id) {
                return;
            }
            on_close_cb(key_close.clone());
        }) as Box<dyn FnMut()>);
        register_on(&conn, "close", close_cb.as_ref().unchecked_ref());
        self._void_closures.push(close_cb);

        let key_err = key;
        let ids_err = self.active_conn_ids.clone();
        let mut on_err_cb = on_error;
        let err_cb = Closure::wrap(Box::new(move |err: JsValue| {
            if ids_err.borrow().get(&key_err).copied() != Some(conn_id) {
                return;
            }
            let err_msg = Reflect::get(&err, &JsValue::from_str("message"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| "Erro no canal P2P".to_string());
            on_err_cb(key_err.clone(), err_msg);
        }) as Box<dyn FnMut(JsValue)>);
        register_on(&conn, "error", err_cb.as_ref().unchecked_ref());
        self._closures.push(err_cb);
    }

    pub fn remove_connection(&mut self, key: &str) {
        self.active_conn_ids.borrow_mut().remove(key);
        if let Some(old_conn) = self.connections.remove(key) {
            call_method0(&old_conn, "close");
        }
    }

    pub fn send_to(&self, key: &str, payload: &str) {
        if let Some(conn) = self.connections.get(key) {
            send_str(conn, payload);
        }
    }

    pub fn broadcast(&self, payload: &str) {
        for conn in self.connections.values() {
            send_str(conn, payload);
        }
    }
}

pub fn connection_peer_id(conn: &JsValue) -> String {
    Reflect::get(conn, &JsValue::from_str("peer"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| "unknown".to_string())
}

fn send_str(conn: &JsValue, payload: &str) {
    let is_open = Reflect::get(conn, &JsValue::from_str("open"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if !is_open {
        return;
    }
    if let Ok(send_val) = Reflect::get(conn, &JsValue::from_str("send")) {
        if let Ok(send_fn) = send_val.dyn_into::<Function>() {
            let _ = send_fn.call1(conn, &JsValue::from_str(payload));
        }
    }
}

fn call_method0(target: &JsValue, name: &str) {
    if let Ok(val) = Reflect::get(target, &JsValue::from_str(name)) {
        if let Ok(func) = val.dyn_into::<Function>() {
            let _ = func.call0(target);
        }
    }
}

fn register_on(target: &JsValue, event: &str, cb: &JsValue) {
    if let Ok(val) = Reflect::get(target, &JsValue::from_str("on")) {
        if let Ok(func) = val.dyn_into::<Function>() {
            let _ = func.call2(target, &JsValue::from_str(event), cb);
        }
    }
}

fn build_peer_options() -> Result<Object, String> {
    let opts = Object::new();
    let _ = Reflect::set(&opts, &JsValue::from_str("debug"), &JsValue::from_f64(1.0));
    let _ = Reflect::set(&opts, &JsValue::from_str("pingInterval"), &JsValue::from_f64(5000.0));

    let ice_servers = Array::new();
    for url in [
        "stun:stun.l.google.com:19302",
        "stun:stun1.l.google.com:19302",
        "stun:stun2.l.google.com:19302",
        "stun:stun.cloudflare.com:3478",
    ] {
        let server = Object::new();
        let _ = Reflect::set(&server, &JsValue::from_str("urls"), &JsValue::from_str(url));
        ice_servers.push(&server);
    }

    let config = Object::new();
    let _ = Reflect::set(&config, &JsValue::from_str("iceServers"), &ice_servers);
    let _ = Reflect::set(&opts, &JsValue::from_str("config"), &config);
    Ok(opts)
}
