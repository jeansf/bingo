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

/// Closures de um objeto JS que ainda pode emitir eventos.
#[derive(Default)]
struct Handlers {
    with_arg: Vec<Closure<dyn FnMut(JsValue)>>,
    void: Vec<Closure<dyn FnMut()>>,
}

struct Connection {
    conn: JsValue,
    handlers: Handlers,
}

#[derive(Default)]
pub struct PeerBridge {
    peer: Option<JsValue>,
    connections: HashMap<String, Connection>,
    peer_gen: Rc<Cell<u64>>,
    next_conn_id: u64,
    active_conn_ids: Rc<RefCell<HashMap<String, u64>>>,
    handlers: Handlers,
    /// Handlers aposentados. Podem estar em execução quando são trocados, então só são
    /// liberados depois, em `reap`.
    retired: Vec<Handlers>,
}

impl PeerBridge {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn destroy(&mut self) {
        for conn in self.detach_all() {
            call_method0(&conn, "close");
        }
        if let Some(peer) = self.peer.take() {
            call_method0(&peer, "destroy");
        }
    }

    /// Como `destroy`, mas deixa as últimas mensagens saírem antes de fechar os canais.
    pub fn destroy_after(&mut self, ms: i32) {
        self.detach_all();
        if let Some(peer) = self.peer.take() {
            crate::app::schedule_timeout(ms, move || call_method0(&peer, "destroy"));
        }
    }

    /// Invalida todos os eventos do Peer atual e devolve as conexões que estavam abertas.
    fn detach_all(&mut self) -> Vec<JsValue> {
        self.peer_gen.set(self.peer_gen.get().wrapping_add(1));
        self.active_conn_ids.borrow_mut().clear();
        self.retired.push(std::mem::take(&mut self.handlers));
        let mut conns = Vec::with_capacity(self.connections.len());
        for (_, c) in self.connections.drain() {
            self.retired.push(c.handlers);
            conns.push(c.conn);
        }
        conns
    }

    /// Libera handlers antigos. Chamar de um timer, nunca de dentro de um evento do PeerJS.
    pub fn reap(&mut self) {
        for h in self.retired.drain(..) {
            drop(h.with_arg);
            drop(h.void);
        }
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
        self.handlers.with_arg.push(open_closure);

        let mut on_conn_cb = on_connection;
        let gen_conn = self.peer_gen.clone();
        let conn_closure = Closure::wrap(Box::new(move |conn: JsValue| {
            if gen_conn.get() != cur_peer_gen {
                return;
            }
            on_conn_cb(conn);
        }) as Box<dyn FnMut(JsValue)>);
        register_on(&peer, "connection", conn_closure.as_ref().unchecked_ref());
        self.handlers.with_arg.push(conn_closure);

        let mut on_disc_cb = on_disconnected;
        let gen_disc = self.peer_gen.clone();
        let disc_closure = Closure::wrap(Box::new(move || {
            if gen_disc.get() != cur_peer_gen {
                return;
            }
            on_disc_cb();
        }) as Box<dyn FnMut()>);
        register_on(&peer, "disconnected", disc_closure.as_ref().unchecked_ref());
        self.handlers.void.push(disc_closure);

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
        self.handlers.with_arg.push(err_closure);

        self.peer = Some(peer);
        Ok(())
    }

    fn flag(&self, name: &str) -> Option<bool> {
        Reflect::get(self.peer.as_ref()?, &JsValue::from_str(name))
            .ok()?
            .as_bool()
    }

    pub fn is_active(&self) -> bool {
        self.peer.is_some() && !self.flag("destroyed").unwrap_or(false)
    }

    pub fn is_disconnected(&self) -> bool {
        self.peer.is_none() || self.flag("disconnected").unwrap_or(false)
    }

    /// O servidor de sinalização já confirmou nosso id.
    pub fn is_signaling_open(&self) -> bool {
        self.flag("open").unwrap_or(false)
    }

    /// Reabre só a sinalização; os canais P2P já abertos continuam vivos.
    pub fn reconnect_signaling(&self) {
        let Some(peer) = self.peer.as_ref() else {
            return;
        };
        if self.is_active() && self.is_disconnected() {
            call_method0(peer, "reconnect");
        }
    }

    pub fn has_connections(&self) -> bool {
        !self.connections.is_empty()
    }

    pub fn connect_to(&mut self, target_peer_id: &str) -> Result<JsValue, String> {
        // Peer.connect() num Peer desconectado emite "error" de forma síncrona e devolve undefined.
        if !self.is_active() || self.is_disconnected() {
            return Err("Sem ligação com o servidor de sinalização".to_string());
        }
        let Some(peer) = self.peer.as_ref() else {
            return Err("PeerJS não está ativo".to_string());
        };
        let connect_fn: Function = Reflect::get(peer, &JsValue::from_str("connect"))
            .map_err(|_| "Método connect não encontrado")?
            .dyn_into()
            .map_err(|_| "Método connect inválido")?;

        let opts = Object::new();
        let _ = Reflect::set(&opts, &JsValue::from_str("reliable"), &JsValue::TRUE);

        let conn = connect_fn
            .call2(peer, &JsValue::from_str(target_peer_id), &opts)
            .map_err(|e| format!("Falha ao conectar à sala: {:?}", e))?;
        if conn.is_undefined() || conn.is_null() {
            return Err("Falha ao abrir o canal com a sala".to_string());
        }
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

        if let Some(old) = self.connections.remove(&key) {
            self.retired.push(old.handlers);
            call_method0(&old.conn, "close");
        }
        let mut handlers = Handlers::default();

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
        handlers.void.push(open_cb);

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
        handlers.with_arg.push(data_cb);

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
        handlers.void.push(close_cb);

        let key_err = key.clone();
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
        handlers.with_arg.push(err_cb);

        self.connections.insert(key, Connection { conn, handlers });
    }

    fn take_connection(&mut self, key: &str) -> Option<JsValue> {
        self.active_conn_ids.borrow_mut().remove(key);
        let old = self.connections.remove(key)?;
        self.retired.push(old.handlers);
        Some(old.conn)
    }

    pub fn remove_connection(&mut self, key: &str) {
        if let Some(conn) = self.take_connection(key) {
            call_method0(&conn, "close");
        }
    }

    /// Envia uma última mensagem e fecha o canal depois que ela teve tempo de sair.
    pub fn dismiss_connection(&mut self, key: &str, farewell: &str) {
        self.send_to(key, farewell);
        if let Some(conn) = self.take_connection(key) {
            crate::app::schedule_timeout(500, move || call_method0(&conn, "close"));
        }
    }

    /// Devolve `false` quando não há canal aberto com `key`.
    pub fn send_to(&self, key: &str, payload: &str) -> bool {
        self.connections
            .get(key)
            .is_some_and(|c| send_str(&c.conn, payload))
    }

    pub fn broadcast(&self, payload: &str) {
        for c in self.connections.values() {
            send_str(&c.conn, payload);
        }
    }
}

pub fn connection_peer_id(conn: &JsValue) -> String {
    Reflect::get(conn, &JsValue::from_str("peer"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| "unknown".to_string())
}

fn send_str(conn: &JsValue, payload: &str) -> bool {
    let is_open = Reflect::get(conn, &JsValue::from_str("open"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !is_open {
        return false;
    }
    Reflect::get(conn, &JsValue::from_str("send"))
        .ok()
        .and_then(|v| v.dyn_into::<Function>().ok())
        .is_some_and(|f| f.call1(conn, &JsValue::from_str(payload)).is_ok())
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

fn ice_server(urls: &[&str], credentials: Option<(&str, &str)>) -> Object {
    let server = Object::new();
    let list = Array::new();
    for url in urls {
        list.push(&JsValue::from_str(url));
    }
    let _ = Reflect::set(&server, &JsValue::from_str("urls"), &list);
    if let Some((user, pass)) = credentials {
        let _ = Reflect::set(&server, &JsValue::from_str("username"), &JsValue::from_str(user));
        let _ = Reflect::set(&server, &JsValue::from_str("credential"), &JsValue::from_str(pass));
    }
    server
}

/// Opções do Peer. `window.BINGO_NET` (ver index.html) pode trocar o servidor de sinalização
/// (`peer`) e acrescentar servidores STUN/TURN próprios (`iceServers`).
fn build_peer_options() -> Result<Object, String> {
    let custom = web_sys::window()
        .and_then(|w| Reflect::get(&w, &JsValue::from_str("BINGO_NET")).ok())
        .filter(|v| v.is_object());
    let custom_field = |name: &str| {
        custom
            .as_ref()
            .and_then(|c| Reflect::get(c, &JsValue::from_str(name)).ok())
            .filter(|v| v.is_object())
    };

    let opts = Object::new();
    let _ = Reflect::set(&opts, &JsValue::from_str("debug"), &JsValue::from_f64(1.0));
    let _ = Reflect::set(&opts, &JsValue::from_str("pingInterval"), &JsValue::from_f64(5000.0));
    if let Some(peer) = custom_field("peer") {
        Object::assign(&opts, peer.unchecked_ref());
    }

    let ice_servers = Array::new();
    if let Some(extra) = custom_field("iceServers") {
        for server in Array::from(&extra).iter() {
            ice_servers.push(&server);
        }
    }
    ice_servers.push(&ice_server(
        &["stun:stun.l.google.com:19302", "stun:stun.cloudflare.com:3478"],
        None,
    ));
    // Retransmissores públicos do PeerJS. Sem TURN, quem está atrás de CGNAT ou NAT simétrico
    // (comum em 4G/5G e redes corporativas) não consegue fechar conexão direta.
    ice_servers.push(&ice_server(
        &["turn:eu-0.turn.peerjs.com:3478", "turn:us-0.turn.peerjs.com:3478"],
        Some(("peerjs", "peerjsp")),
    ));

    let config = Object::new();
    let _ = Reflect::set(&config, &JsValue::from_str("iceServers"), &ice_servers);
    let _ = Reflect::set(&opts, &JsValue::from_str("config"), &config);
    Ok(opts)
}
