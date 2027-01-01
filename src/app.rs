use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::audio;
use crate::bingo::{
    draw_next_number, generate_room_code, letter_for, BingoCard, BingoMode, GamePhase,
};
use crate::peer::{connection_peer_id, room_code_to_peer_id, PeerBridge};
use crate::protocol::{ClientToHost, HostToClient, PlayerSummary, PublicRoomState, WinnerInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppView {
    #[default]
    Home,
    Room,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HomeTab {
    #[default]
    Create,
    Join,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoomTab {
    #[default]
    Card,
    Draw,
    Players,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideDir {
    FromRight,
    FromLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    None,
    Host,
    Player,
}

#[derive(Debug, Clone)]
pub struct HostPlayerRecord {
    pub id: String,
    pub name: String,
    pub is_host: bool,
    pub has_card: bool,
    pub marked_count: u8,
    pub remaining_to_win: usize,
    pub connected: bool,
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub id: u64,
    pub kind: &'static str, // "info", "success", "warning", "error"
    pub title: String,
    pub body: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DrawAlert {
    pub number: u8,
    pub letter: char,
    pub on_my_card: bool,
    pub has_card: bool,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedHostSession {
    pub room_code: String,
    pub host_name: String,
    pub phase: GamePhase,
    pub mode: BingoMode,
    pub drawn_numbers: Vec<u8>,
    pub current_number: Option<u8>,
    pub my_card: Option<BingoCard>,
    pub winner: Option<WinnerInfo>,
    pub players: Vec<PlayerSummary>,
    pub auto_rejoin: bool,
    pub saved_at_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedPlayerSession {
    pub room_code: String,
    pub player_name: String,
    pub my_card: Option<BingoCard>,
    pub auto_rejoin: bool,
    pub saved_at_ms: f64,
}

pub struct App {
    pub view: AppView,
    pub home_tab: HomeTab,
    pub room_tab: RoomTab,
    pub pending_slide: std::cell::Cell<Option<SlideDir>>,
    pub last_swipe_ms: f64,
    pub role: Role,
    pub my_id: String,
    pub my_name: String,
    pub join_code_input: String,
    pub create_mode: BingoMode,
    pub host_wants_card_on_create: bool,

    pub room_code: String,
    pub host_name: String,
    pub phase: GamePhase,
    pub mode: BingoMode,
    pub drawn_numbers: Vec<u8>,
    pub current_number: Option<u8>,
    pub players: Vec<PlayerSummary>,
    pub winner: Option<WinnerInfo>,

    // Host-side authoritative player table
    pub host_players: HashMap<String, HostPlayerRecord>,

    // Local player's card (also used by Host when host has a card)
    pub my_card: Option<BingoCard>,

    // Resilience & reconnect state
    pub resumable_host: Option<SavedHostSession>,
    pub is_resuming_host: bool,
    pub host_retry_gen: u64,
    pub host_retry_count: u8,
    pub player_reconnect_gen: u64,
    pub join_retry_gen: u64,
    pub join_retry_count: u8,

    // UI & UX state
    pub connecting: bool,
    pub connected_to_host: bool,
    pub home_error: Option<String>,
    pub muted: bool,
    pub auto_draw_secs: u32, // 0 = manual, 5 or 8 = auto
    pub auto_draw_gen: u64,
    pub is_rolling: bool,
    pub roll_gen: u64,
    pub unseen_card_hit: bool,
    pub last_draw_alert: Option<DrawAlert>,
    pub invalid_cell_idx: Option<usize>,
    pub notif_prompt_dismissed: bool,
    pub notif_request_in_flight: bool,
    pub toasts: Vec<ToastMessage>,
    pub next_toast_id: u64,

    pub peer: PeerBridge,
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = RefCell::new(None);
    static RENDER_QUEUED: std::cell::Cell<bool> = std::cell::Cell::new(false);
    static LIFECYCLE_INSTALLED: std::cell::Cell<bool> = std::cell::Cell::new(false);
}

pub fn init_app() -> Rc<RefCell<App>> {
    let saved_name = load_saved_name().unwrap_or_default();
    let url_room = load_room_from_url().unwrap_or_default();
    let saved_host = load_host_session();
    let saved_player = load_player_session();
    let initial_home_tab = if url_room.is_empty() {
        HomeTab::Create
    } else {
        HomeTab::Join
    };

    let auto_host = saved_host
        .as_ref()
        .map(|h| h.auto_rejoin && (url_room.is_empty() || h.room_code == url_room))
        .unwrap_or(false);
    let auto_player = if !auto_host {
        saved_player
            .as_ref()
            .filter(|p| {
                p.auto_rejoin
                    && !p.player_name.trim().is_empty()
                    && (url_room.is_empty() || p.room_code == url_room)
            })
            .cloned()
    } else {
        None
    };

    let app = Rc::new(RefCell::new(App {
        view: AppView::Home,
        home_tab: initial_home_tab,
        room_tab: RoomTab::Card,
        pending_slide: std::cell::Cell::new(None),
        last_swipe_ms: 0.0,
        role: Role::None,
        my_id: String::new(),
        my_name: saved_name,
        join_code_input: url_room,
        create_mode: BingoMode::LineOrDiagonal,
        host_wants_card_on_create: true,
        room_code: String::new(),
        host_name: String::new(),
        phase: GamePhase::Lobby,
        mode: BingoMode::LineOrDiagonal,
        drawn_numbers: Vec::new(),
        current_number: None,
        players: Vec::new(),
        winner: None,
        host_players: HashMap::new(),
        my_card: None,
        resumable_host: saved_host,
        is_resuming_host: false,
        host_retry_gen: 0,
        host_retry_count: 0,
        player_reconnect_gen: 0,
        join_retry_gen: 0,
        join_retry_count: 0,
        connecting: false,
        connected_to_host: false,
        home_error: None,
        muted: false,
        auto_draw_secs: 0,
        auto_draw_gen: 0,
        is_rolling: false,
        roll_gen: 0,
        unseen_card_hit: false,
        last_draw_alert: None,
        invalid_cell_idx: None,
        notif_prompt_dismissed: false,
        notif_request_in_flight: false,
        toasts: Vec::new(),
        next_toast_id: 1,
        peer: PeerBridge::new(),
    }));

    APP.with(|cell| {
        *cell.borrow_mut() = Some(app.clone());
    });

    install_lifecycle_listeners();

    if auto_host {
        schedule_timeout(20, || {
            with_app(|app| app.resume_host_room());
        });
    } else if let Some(ps) = auto_player {
        schedule_timeout(20, move || {
            with_app(|app| app.resume_player_session(ps));
        });
    }

    app
}

fn install_lifecycle_listeners() {
    let already = LIFECYCLE_INSTALLED.with(|c| {
        let prev = c.get();
        c.set(true);
        prev
    });
    if already {
        return;
    }

    let Some(window) = web_sys::window() else {
        return;
    };

    if let Some(doc) = window.document() {
        let vis_cb = Closure::wrap(Box::new(move || {
            if !is_document_hidden() {
                with_app(|app| app.on_foreground_or_online());
            }
        }) as Box<dyn FnMut()>);
        let _ = doc.add_event_listener_with_callback("visibilitychange", vis_cb.as_ref().unchecked_ref());
        vis_cb.forget();
    }

    for evt in ["pageshow", "focus", "online"] {
        let cb = Closure::wrap(Box::new(move || {
            with_app(|app| app.on_foreground_or_online());
        }) as Box<dyn FnMut()>);
        let _ = window.add_event_listener_with_callback(evt, cb.as_ref().unchecked_ref());
        cb.forget();
    }

    for unload_evt in ["beforeunload", "pagehide"] {
        let cb = Closure::wrap(Box::new(move || {
            with_app(|app| {
                app.peer.destroy();
            });
        }) as Box<dyn FnMut()>);
        let _ = window.add_event_listener_with_callback(unload_evt, cb.as_ref().unchecked_ref());
        cb.forget();
    }

    let hash_cb = Closure::wrap(Box::new(move || {
        if let Some(code) = load_room_from_url() {
            let changed = with_app(|app| {
                if app.view == AppView::Home && !app.connecting {
                    app.join_code_input = code;
                    app.home_tab = HomeTab::Join;
                    app.home_error = None;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if changed {
                render_now();
            }
        }
    }) as Box<dyn FnMut()>);
    let _ = window.add_event_listener_with_callback("hashchange", hash_cb.as_ref().unchecked_ref());
    hash_cb.forget();
}

pub fn with_app<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut App) -> R,
{
    let rc = APP.with(|cell| cell.borrow().clone())?;
    let mut borrow = rc.borrow_mut();
    Some(f(&mut borrow))
}

pub fn with_app_ref<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&App) -> R,
{
    let rc = APP.with(|cell| cell.borrow().clone())?;
    let borrow = rc.borrow();
    Some(f(&borrow))
}

thread_local! {
    static RENDER_CB: RefCell<Option<Closure<dyn FnMut(JsValue)>>> = RefCell::new(None);
}

pub fn render_now() {
    let already = RENDER_QUEUED.with(|q| {
        let prev = q.get();
        q.set(true);
        prev
    });
    if already {
        return;
    }
    let promise = js_sys::Promise::resolve(&JsValue::UNDEFINED);
    RENDER_CB.with(|cell| {
        let mut opt = cell.borrow_mut();
        if opt.is_none() {
            *opt = Some(Closure::wrap(Box::new(|_: JsValue| {
                RENDER_QUEUED.with(|q| q.set(false));
                crate::ui::render();
            }) as Box<dyn FnMut(JsValue)>));
        }
        if let Some(cb) = opt.as_ref() {
            let _ = promise.then(cb);
        }
    });
}

impl App {
    pub fn push_toast(&mut self, kind: &'static str, title: impl Into<String>, body: impl Into<String>) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(ToastMessage {
            id,
            kind,
            title: title.into(),
            body: body.into(),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        crate::ui::render_toasts(self);
        schedule_timeout(4200, move || {
            let changed = with_app(|app| {
                let before = app.toasts.len();
                app.toasts.retain(|t| t.id != id);
                if before != app.toasts.len() {
                    crate::ui::render_toasts(app);
                }
            });
            let _ = changed;
        });
    }

    pub fn set_home_tab(&mut self, tab: HomeTab) {
        if self.home_tab != tab {
            let dir = match (self.home_tab, tab) {
                (HomeTab::Join, HomeTab::Create) => SlideDir::FromRight,
                (HomeTab::Create, HomeTab::Join) => SlideDir::FromLeft,
                _ => SlideDir::FromRight,
            };
            self.pending_slide.set(Some(dir));
        }
        self.home_tab = tab;
        self.home_error = None;
        render_now();
    }

    pub fn swipe_home_tab(&mut self, delta: i32) {
        let next = match (self.home_tab, delta) {
            (HomeTab::Join, d) if d > 0 => HomeTab::Create,
            (HomeTab::Create, d) if d < 0 => HomeTab::Join,
            _ => return,
        };
        self.last_swipe_ms = js_sys::Date::now();
        self.set_home_tab(next);
    }

    fn room_tab_order(&self) -> [RoomTab; 3] {
        if self.role == Role::Host {
            [RoomTab::Draw, RoomTab::Card, RoomTab::Players]
        } else {
            [RoomTab::Card, RoomTab::Draw, RoomTab::Players]
        }
    }

    pub fn set_room_tab(&mut self, tab: RoomTab) {
        if self.room_tab != tab {
            let order = self.room_tab_order();
            let old_idx = order.iter().position(|&t| t == self.room_tab).unwrap_or(0);
            let new_idx = order.iter().position(|&t| t == tab).unwrap_or(0);
            let dir = if new_idx > old_idx {
                SlideDir::FromRight
            } else {
                SlideDir::FromLeft
            };
            self.pending_slide.set(Some(dir));
        }
        self.room_tab = tab;
        if tab == RoomTab::Card {
            self.unseen_card_hit = false;
        }
        render_now();
    }

    pub fn swipe_room_tab(&mut self, delta: i32) {
        if self.phase == GamePhase::Finished {
            return;
        }
        let order = self.room_tab_order();
        let idx = order.iter().position(|&t| t == self.room_tab).unwrap_or(0) as i32;
        let next_idx = idx + delta;
        if next_idx < 0 || next_idx >= order.len() as i32 {
            return;
        }
        self.last_swipe_ms = js_sys::Date::now();
        self.set_room_tab(order[next_idx as usize]);
    }

    pub fn prompt_notifications(&mut self) {
        match audio::notification_permission_state() {
            "granted" => {
                self.notif_prompt_dismissed = true;
                self.notif_request_in_flight = false;
                self.push_toast(
                    "success",
                    "Notificações ativas!",
                    "Você receberá alertas sempre que um número for sorteado.",
                );
                render_now();
            }
            "denied" => {
                self.notif_prompt_dismissed = true;
                self.push_toast(
                    "warning",
                    "Notificações bloqueadas",
                    "Para receber alertas, libere as notificações deste site nas configurações do navegador.",
                );
            }
            "unsupported" => {
                self.notif_prompt_dismissed = true;
                self.push_toast(
                    "info",
                    "Notificações indisponíveis",
                    "Este navegador não suporta notificações em segundo plano.",
                );
                render_now();
            }
            _ => {
                if self.notif_request_in_flight {
                    return;
                }
                self.notif_request_in_flight = true;
                audio::request_notification_permission_with(|granted| {
                    with_app(|app| {
                        app.notif_request_in_flight = false;
                        app.notif_prompt_dismissed = true;
                        if granted {
                            app.push_toast(
                                "success",
                                "Notificações ativadas!",
                                "Você será avisado quando sair um número.",
                            );
                        } else {
                            app.push_toast(
                                "info",
                                "Notificações não ativadas",
                                "Você ainda pode acompanhar os números direto na tela.",
                            );
                        }
                    });
                    render_now();
                });
            }
        }
    }

    pub fn dismiss_notif_prompt(&mut self) {
        self.notif_prompt_dismissed = true;
        render_now();
    }

    fn maybe_prompt_notifications_on_enter(&mut self) {
        if audio::notification_permission_state() == "default" && !self.notif_request_in_flight {
            self.notif_request_in_flight = true;
            audio::request_notification_permission_with(|granted| {
                with_app(|app| {
                    app.notif_request_in_flight = false;
                    if granted {
                        app.notif_prompt_dismissed = true;
                        app.push_toast(
                            "success",
                            "Notificações ativadas!",
                            "Você será avisado quando sair um número.",
                        );
                    }
                });
                render_now();
            });
        }
    }

    pub fn create_room(&mut self) {
        let name = self.my_name.trim().to_string();
        if name.is_empty() {
            self.home_error = Some("Digite seu nome para criar a sala.".to_string());
            render_now();
            return;
        }
        save_name(&name);
        self.maybe_prompt_notifications_on_enter();
        self.home_error = None;
        self.connecting = true;
        self.is_resuming_host = false;
        self.host_retry_count = 0;
        self.host_retry_gen += 1;
        self.role = Role::Host;
        self.room_tab = RoomTab::Draw;

        let code = generate_room_code();
        self.room_code = code;
        self.host_name = name;
        self.mode = self.create_mode;
        self.phase = GamePhase::Lobby;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.auto_draw_secs = 0;
        self.auto_draw_gen += 1;
        self.is_rolling = false;
        self.roll_gen += 1;
        self.unseen_card_hit = false;
        self.host_players.clear();

        if self.host_wants_card_on_create {
            self.my_card = Some(BingoCard::generate());
        } else {
            self.my_card = None;
        }

        render_now();
        self.start_host_peer(false);
    }

    pub fn resume_host_room(&mut self) {
        let Some(saved) = self.resumable_host.clone().or_else(load_host_session) else {
            return;
        };
        self.home_error = None;
        self.connecting = true;
        self.is_resuming_host = true;
        self.host_retry_count = 0;
        self.host_retry_gen += 1;
        self.role = Role::Host;
        self.room_tab = RoomTab::Draw;

        self.room_code = saved.room_code.clone();
        self.host_name = saved.host_name.clone();
        self.my_name = saved.host_name.clone();
        self.phase = saved.phase;
        self.mode = saved.mode;
        self.drawn_numbers = saved.drawn_numbers.clone();
        self.current_number = saved.current_number;
        self.my_card = saved.my_card.clone();
        self.winner = saved.winner.clone();
        self.last_draw_alert = None;
        self.auto_draw_secs = 0;
        self.auto_draw_gen += 1;
        self.is_rolling = false;
        self.roll_gen += 1;
        self.unseen_card_hit = false;

        self.host_players.clear();
        for p in saved.players {
            if !p.is_host {
                self.host_players.insert(
                    p.id.clone(),
                    HostPlayerRecord {
                        id: p.id,
                        name: p.name,
                        is_host: false,
                        has_card: p.has_card,
                        marked_count: p.marked_count,
                        remaining_to_win: p.remaining_to_win,
                        connected: false,
                    },
                );
            }
        }
        self.view = AppView::Room;
        self.connected_to_host = false;
        render_now();
        self.start_host_peer(true);
    }

    pub fn discard_resumable_host(&mut self) {
        self.resumable_host = None;
        clear_host_session();
        render_now();
    }

    fn on_foreground_or_online(&mut self) {
        if self.role == Role::Host && self.view == AppView::Room {
            self.ensure_host_signaling();
        } else if self.role == Role::Player && self.view == AppView::Room && !self.connected_to_host
        {
            self.manual_reconnect();
        }
    }

    fn ensure_host_signaling(&mut self) {
        if self.role != Role::Host || self.view != AppView::Room {
            return;
        }
        if !self.peer.is_active() {
            self.host_retry_gen += 1;
            self.is_resuming_host = true;
            self.start_host_peer(true);
        } else if self.peer.is_disconnected() {
            self.connected_to_host = false;
            self.peer.reconnect_if_disconnected();
            render_now();
        }
    }

    fn start_host_peer(&mut self, resuming: bool) {
        let peer_id = room_code_to_peer_id(&self.room_code);
        let retry_gen = self.host_retry_gen;
        let mut opened_once = false;

        let res = self.peer.start_peer(
            Some(&peer_id),
            move |assigned_id| {
                with_app(|app| {
                    let first_open = !opened_once;
                    opened_once = true;
                    app.my_id = assigned_id;
                    app.connecting = false;
                    app.connected_to_host = true;
                    app.is_resuming_host = false;
                    app.host_retry_count = 0;
                    app.view = AppView::Room;
                    app.sync_host_self_record();
                    app.rebuild_public_players();
                    app.persist_host_session(true);
                    if first_open {
                        schedule_host_watchdog(retry_gen);
                        if resuming {
                            app.push_toast(
                                "success",
                                "Sala recuperada!",
                                format!(
                                    "Sala {} restaurada com {} bolas sorteadas.",
                                    app.room_code,
                                    app.drawn_numbers.len()
                                ),
                            );
                        } else {
                            app.push_toast(
                                "success",
                                "Sala criada!",
                                format!("Compartilhe o link ou código {} com os jogadores.", app.room_code),
                            );
                        }
                    }
                });
                render_now();
            },
            move |conn| {
                let remote_id = connection_peer_id(&conn);
                with_app(|app| {
                    let key = remote_id.clone();
                    app.peer.attach_connection_handlers(
                        key,
                        conn,
                        |_peer_key| {},
                        |peer_key, raw| {
                            handle_host_incoming_message(&peer_key, &raw);
                        },
                        |peer_key| {
                            with_app(|app| {
                                app.peer.remove_connection(&peer_key);
                                if let Some(rec) = app.host_players.get_mut(&peer_key) {
                                    rec.connected = false;
                                }
                                app.rebuild_public_players();
                                app.broadcast_state_sync();
                                app.persist_host_session(true);
                            });
                            render_now();
                        },
                        |_peer_key, _err| {},
                    );
                });
            },
            move || {
                with_app(|app| {
                    if app.role == Role::Host && app.view == AppView::Room {
                        app.connected_to_host = false;
                        app.peer.reconnect_if_disconnected();
                        schedule_host_signaling_reconnect(retry_gen, 0);
                    }
                });
                render_now();
            },
            move |err_type, err_msg| {
                let mut should_retry = false;
                with_app(|app| {
                    let in_host_room = app.role == Role::Host
                        && (app.is_resuming_host || app.view == AppView::Room);
                    let can_retry_id = err_type == "unavailable-id"
                        && in_host_room
                        && app.host_retry_count < 24;
                    let transient_net = in_host_room
                        && matches!(
                            err_type.as_str(),
                            "network" | "lost-connection" | "server-error" | "socket-error" | "disconnected"
                        )
                        && app.host_retry_count < 24;

                    if can_retry_id || transient_net {
                        app.host_retry_count += 1;
                        app.connected_to_host = false;
                        should_retry = true;
                        if can_retry_id || !app.peer.is_active() {
                            app.peer.destroy();
                        }
                    } else {
                        app.connecting = false;
                        app.is_resuming_host = false;
                        if in_host_room {
                            app.connected_to_host = false;
                            if err_type == "unavailable-id" || !app.peer.is_active() {
                                app.peer.destroy();
                            }
                            if err_type == "unavailable-id" {
                                app.push_toast(
                                    "error",
                                    "Sinal da sala ocupado",
                                    "Não foi possível retomar o sinal da sala ainda. Toque em Reconectar para tentar novamente.",
                                );
                            } else {
                                app.push_toast("error", "Erro na conexão", err_msg);
                            }
                        } else if err_type == "unavailable-id" {
                            app.home_error =
                                Some("Código em uso, tente criar ou retomar novamente.".to_string());
                            app.peer.destroy();
                            app.view = AppView::Home;
                            app.role = Role::None;
                        } else if app.view == AppView::Home {
                            app.home_error = Some(format!("Erro de rede: {}", err_msg));
                            app.peer.destroy();
                            app.role = Role::None;
                        } else {
                            app.push_toast("error", "Erro na conexão", err_msg);
                        }
                    }
                });
                if should_retry {
                    schedule_timeout(2000, move || {
                        with_app(|app| {
                            if app.role == Role::Host && app.host_retry_gen == retry_gen {
                                if app.peer.is_active() && app.peer.is_disconnected() {
                                    app.peer.reconnect_if_disconnected();
                                } else if !app.peer.is_active() {
                                    app.is_resuming_host = true;
                                    app.start_host_peer(true);
                                }
                            }
                        });
                    });
                }
                render_now();
            },
        );

        if let Err(e) = res {
            self.connecting = false;
            self.is_resuming_host = false;
            if resuming || self.view == AppView::Room {
                self.connected_to_host = false;
                self.push_toast("error", "Erro na conexão", e);
            } else {
                self.role = Role::None;
                self.view = AppView::Home;
                self.home_error = Some(e);
            }
            render_now();
        }
    }

    pub fn join_room(&mut self) {
        let name = self.my_name.trim().to_string();
        if name.is_empty() {
            self.home_error = Some("Digite seu nome antes de entrar.".to_string());
            render_now();
            return;
        }
        let clean_code: String = self
            .join_code_input
            .trim()
            .to_uppercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if clean_code.len() < 4 {
            self.home_error = Some("Digite um código de sala válido.".to_string());
            render_now();
            return;
        }

        save_name(&name);
        self.maybe_prompt_notifications_on_enter();
        self.home_error = None;
        self.connecting = true;
        self.connected_to_host = false;
        self.role = Role::Player;
        self.room_tab = RoomTab::Card;
        self.room_code = clean_code.clone();
        self.join_retry_gen += 1;
        self.join_retry_count = 0;
        self.player_reconnect_gen += 1;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.is_rolling = false;
        self.roll_gen += 1;
        self.unseen_card_hit = false;

        let preserved_card = load_player_session()
            .filter(|p| p.room_code == clean_code)
            .and_then(|p| p.my_card);
        self.my_card = preserved_card.or_else(|| Some(BingoCard::generate()));
        render_now();

        self.start_player_peer(false);
    }

    fn resume_player_session(&mut self, ps: SavedPlayerSession) {
        self.home_error = None;
        self.connecting = true;
        self.connected_to_host = false;
        self.role = Role::Player;
        self.room_tab = RoomTab::Card;
        self.room_code = ps.room_code;
        self.my_name = ps.player_name;
        self.my_card = ps.my_card.or_else(|| Some(BingoCard::generate()));
        self.join_retry_gen += 1;
        self.join_retry_count = 0;
        self.player_reconnect_gen += 1;
        let rgen = self.player_reconnect_gen;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.is_rolling = false;
        self.roll_gen += 1;
        self.unseen_card_hit = false;
        self.view = AppView::Room;
        render_now();

        self.start_player_peer(true);
        schedule_player_reconnect(rgen, 0);
    }

    pub fn manual_reconnect(&mut self) {
        if self.role == Role::Host && self.view == AppView::Room {
            self.host_retry_count = 0;
            self.host_retry_gen += 1;
            self.is_resuming_host = true;
            self.connected_to_host = false;
            self.connecting = true;
            if !self.peer.is_active() {
                self.start_host_peer(true);
            } else if self.peer.is_disconnected() {
                self.peer.reconnect_if_disconnected();
            } else {
                self.connecting = false;
                self.connected_to_host = true;
                self.is_resuming_host = false;
            }
            render_now();
            return;
        }
        if self.role != Role::Player || self.view != AppView::Room {
            return;
        }
        self.connected_to_host = false;
        self.connecting = true;
        self.player_reconnect_gen += 1;
        let gen = self.player_reconnect_gen;
        if !self.peer.is_active() || self.peer.is_disconnected() {
            self.start_player_peer(true);
        } else {
            let host_peer_id = room_code_to_peer_id(&self.room_code);
            self.connect_player_to_host(&host_peer_id, true);
        }
        schedule_player_reconnect(gen, 0);
        render_now();
    }

    fn start_player_peer(&mut self, resuming: bool) {
        let target_host_peer = room_code_to_peer_id(&self.room_code);
        let jgen = self.join_retry_gen;

        if !resuming {
            schedule_timeout(11_000, move || {
                let mut timed_out = false;
                with_app(|app| {
                    if app.view == AppView::Home
                        && app.role == Role::Player
                        && app.connecting
                        && app.join_retry_gen == jgen
                    {
                        app.connecting = false;
                        app.join_retry_gen += 1;
                        app.home_error = Some(format!(
                            "Não foi possível conectar à sala {}. Confira se o dono está com a sala aberta e tente novamente.",
                            app.room_code
                        ));
                        app.peer.destroy();
                        app.role = Role::None;
                        timed_out = true;
                    }
                });
                if timed_out {
                    render_now();
                }
            });
        }

        let res = self.peer.start_peer(
            None,
            move |assigned_id| {
                let host_peer_id = target_host_peer.clone();
                with_app(|app| {
                    if app.role != Role::Player {
                        return;
                    }
                    app.my_id = assigned_id;
                    if !app.connected_to_host {
                        app.connect_player_to_host(&host_peer_id, resuming);
                    }
                });
            },
            |_| {},
            move || {
                with_app(|app| {
                    if app.role == Role::Player && (app.connecting || app.view == AppView::Room) {
                        app.peer.reconnect_if_disconnected();
                    }
                });
            },
            move |err_type, err_msg| {
                let mut retry_delay_ms: Option<i32> = None;
                with_app(|app| {
                    if app.view == AppView::Home && app.role == Role::Player {
                        let transient = matches!(
                            err_type.as_str(),
                            "peer-unavailable" | "network" | "disconnected" | "socket-error"
                        );
                        if transient && app.connecting && app.join_retry_count < 4 {
                            app.join_retry_count += 1;
                            let delay = 800 + (app.join_retry_count as i32) * 500;
                            retry_delay_ms = Some(delay);
                            return;
                        }

                        app.connecting = false;
                        app.join_retry_gen += 1;
                        let friendly = if err_type == "peer-unavailable" {
                            format!(
                                "Sala {} não encontrada. Confira se o dono está com a sala aberta e tente novamente.",
                                app.room_code
                            )
                        } else {
                            format!("Erro ao conectar: {}", err_msg)
                        };
                        app.home_error = Some(friendly);
                        app.peer.destroy();
                        app.role = Role::None;
                    } else if app.view == AppView::Room && app.role == Role::Player {
                        app.connecting = false;
                        if err_type != "peer-unavailable"
                            && err_type != "network"
                            && err_type != "disconnected"
                        {
                            app.push_toast("error", "Erro de conexão", err_msg);
                        }
                    }
                });

                if let Some(delay) = retry_delay_ms {
                    schedule_timeout(delay, move || {
                        with_app(|app| {
                            if app.view == AppView::Home
                                && app.role == Role::Player
                                && app.connecting
                                && app.join_retry_gen == jgen
                            {
                                if !app.peer.is_active() {
                                    app.start_player_peer(false);
                                } else {
                                    app.peer.reconnect_if_disconnected();
                                    let host_peer_id = room_code_to_peer_id(&app.room_code);
                                    app.connect_player_to_host(&host_peer_id, false);
                                }
                            }
                        });
                    });
                } else {
                    render_now();
                }
            },
        );

        if let Err(e) = res {
            self.connecting = false;
            self.join_retry_gen += 1;
            if self.view == AppView::Home {
                self.role = Role::None;
                self.home_error = Some(e);
            }
            render_now();
        }
    }

    fn connect_player_to_host(&mut self, host_peer_id: &str, resuming: bool) {
        match self.peer.connect_to(host_peer_id) {
            Ok(conn) => {
                self.peer.attach_connection_handlers(
                    "host".to_string(),
                    conn,
                    move |_| {
                        with_app(|app| {
                            app.connected_to_host = true;
                            app.connecting = false;
                            app.join_retry_gen += 1;
                            app.player_reconnect_gen += 1;
                            app.view = AppView::Room;
                            app.persist_player_session(true);
                            let card = app.my_card.as_ref();
                            let msg = ClientToHost::Join {
                                player_id: app.my_id.clone(),
                                name: app.my_name.trim().to_string(),
                                has_card: card.is_some(),
                                marked_count: card.map(|c| c.marked_count()).unwrap_or(0),
                                remaining_to_win: card
                                    .map(|c| c.remaining_to_win(&app.drawn_numbers, app.mode))
                                    .unwrap_or(25),
                            };
                            if let Ok(json) = serde_json::to_string(&msg) {
                                app.peer.send_to("host", &json);
                            }
                            if resuming {
                                app.push_toast(
                                    "success",
                                    "Reconectado!",
                                    "Sua cartela e os números foram sincronizados.",
                                );
                            }
                        });
                        render_now();
                    },
                    |_, raw| {
                        handle_client_incoming_message(&raw);
                    },
                    |_| {
                        with_app(|app| {
                            if app.role != Role::Player || app.view != AppView::Room {
                                return;
                            }
                            let was_connected = app.connected_to_host;
                            app.connected_to_host = false;
                            app.player_reconnect_gen += 1;
                            let gen = app.player_reconnect_gen;
                            if was_connected {
                                app.push_toast(
                                    "warning",
                                    "Conexão perdida",
                                    "Sua cartela continua salva. Reconectando automaticamente...",
                                );
                            }
                            schedule_player_reconnect(gen, 0);
                        });
                        render_now();
                    },
                    |_, _err| {
                        with_app(|app| {
                            if app.role == Role::Player && app.view == AppView::Room {
                                app.connecting = false;
                            }
                        });
                    },
                );
            }
            Err(e) => {
                self.connecting = false;
                self.join_retry_gen += 1;
                if self.view == AppView::Home {
                    self.home_error = Some(e);
                    self.peer.destroy();
                    self.role = Role::None;
                }
                render_now();
            }
        }
    }

    pub fn leave_room(&mut self) {
        if self.role == Role::Host {
            self.persist_host_session(false);
        } else if self.role == Role::Player {
            clear_player_session();
        }
        self.auto_draw_gen += 1;
        self.auto_draw_secs = 0;
        self.roll_gen += 1;
        self.host_retry_gen += 1;
        self.player_reconnect_gen += 1;
        self.join_retry_gen += 1;
        self.is_resuming_host = false;
        self.is_rolling = false;
        self.unseen_card_hit = false;
        self.peer.destroy();
        self.view = AppView::Home;
        self.role = Role::None;
        self.connected_to_host = false;
        self.connecting = false;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.players.clear();
        self.host_players.clear();
        self.winner = None;
        self.my_card = None;
        self.last_draw_alert = None;
        render_now();
    }

    pub fn toggle_host_card(&mut self) {
        if self.role != Role::Host {
            return;
        }
        if self.my_card.is_some() {
            if self.phase == GamePhase::Lobby {
                self.my_card = None;
                if self.room_tab == RoomTab::Card {
                    self.room_tab = RoomTab::Draw;
                }
                self.push_toast("info", "Cartela removida", "Você está apenas apresentando o sorteio.");
            } else {
                self.push_toast("warning", "Partida em andamento", "Você já está jogando nesta rodada.");
            }
        } else {
            self.my_card = Some(BingoCard::generate());
            self.push_toast(
                "success",
                "Cartela garantida!",
                "Acesse a aba Cartela para acompanhar e marcar.",
            );
        }
        self.sync_host_self_record();
        self.rebuild_public_players();
        self.broadcast_state_sync();
        self.persist_host_session(true);
        render_now();
    }

    pub fn regenerate_my_card(&mut self) {
        if self.phase != GamePhase::Lobby {
            return;
        }
        if self.my_card.is_none() {
            return;
        }
        self.my_card = Some(BingoCard::generate());
        audio::play_mark_sound(self.muted, true);
        if self.role == Role::Host {
            self.sync_host_self_record();
            self.rebuild_public_players();
            self.broadcast_state_sync();
            self.persist_host_session(true);
        } else {
            self.persist_player_session(true);
            self.send_client_progress();
        }
        render_now();
    }

    pub fn set_host_mode(&mut self, mode: BingoMode) {
        if self.role != Role::Host || self.phase != GamePhase::Lobby {
            return;
        }
        self.mode = mode;
        self.sync_host_self_record();
        self.rebuild_public_players();
        self.broadcast_state_sync();
        self.persist_host_session(true);
        render_now();
    }

    pub fn start_game(&mut self) {
        if self.role != Role::Host || self.phase != GamePhase::Lobby {
            return;
        }
        self.phase = GamePhase::Playing;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.is_rolling = false;
        self.roll_gen += 1;
        self.unseen_card_hit = false;
        self.room_tab = RoomTab::Draw;
        self.sync_host_self_record();
        self.rebuild_public_players();

        let msg = HostToClient::GameStarted {
            state: self.build_public_state(),
        };
        if let Ok(json) = serde_json::to_string(&msg) {
            self.peer.broadcast(&json);
        }
        self.persist_host_session(true);
        self.push_toast("success", "Partida iniciada!", "Sorteie a primeira bola.");
        render_now();
    }

    pub fn draw_number(&mut self) {
        if self.role != Role::Host || self.phase != GamePhase::Playing || self.is_rolling {
            return;
        }
        let Some(target_num) = draw_next_number(&self.drawn_numbers) else {
            self.push_toast("info", "Fim dos números", "Todas as 75 bolas já foram sorteadas!");
            self.auto_draw_secs = 0;
            self.auto_draw_gen += 1;
            render_now();
            return;
        };

        // Random suspense duration between 1100ms and 2450ms
        let duration_ms = 1100 + (js_sys::Math::random() * 1350.0).floor() as u32;
        self.is_rolling = true;
        self.roll_gen += 1;
        let gen = self.roll_gen;

        let rolling_msg = HostToClient::DrawRolling { duration_ms };
        if let Ok(json) = serde_json::to_string(&rolling_msg) {
            self.peer.broadcast(&json);
        }

        audio::play_tick_sound(self.muted, 0.0);
        render_now();

        schedule_roll_step(gen, 0, duration_ms, Some(target_num));
    }

    fn finish_host_draw(&mut self, num: u8) {
        if self.role != Role::Host || self.phase != GamePhase::Playing {
            return;
        }
        self.is_rolling = false;
        self.drawn_numbers.push(num);
        self.current_number = Some(num);
        self.sync_host_self_record();
        self.rebuild_public_players();

        let msg = HostToClient::NumberDrawn {
            number: num,
            drawn_numbers: self.drawn_numbers.clone(),
        };
        if let Ok(json) = serde_json::to_string(&msg) {
            self.peer.broadcast(&json);
        }

        self.on_number_drawn_feedback(num);
        self.persist_host_session(true);
        render_now();

        if self.auto_draw_secs > 0 {
            let secs = self.auto_draw_secs;
            self.auto_draw_gen += 1;
            let agen = self.auto_draw_gen;
            schedule_auto_draw(secs, agen);
        }
    }

    pub fn set_auto_draw(&mut self, secs: u32) {
        if self.role != Role::Host {
            return;
        }
        self.auto_draw_secs = secs;
        self.auto_draw_gen += 1;
        let gen = self.auto_draw_gen;
        if secs > 0 && self.phase == GamePhase::Playing {
            if !self.is_rolling {
                schedule_auto_draw(secs, gen);
            }
            self.push_toast(
                "info",
                "Sorteio automático ativo",
                format!("Um novo número será sorteado a cada {}s.", secs),
            );
        }
        render_now();
    }

    pub fn start_new_round(&mut self) {
        if self.role != Role::Host {
            return;
        }
        self.auto_draw_gen += 1;
        self.auto_draw_secs = 0;
        self.roll_gen += 1;
        self.is_rolling = false;
        self.unseen_card_hit = false;
        self.phase = GamePhase::Lobby;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        if self.my_card.is_some() {
            self.my_card = Some(BingoCard::generate());
        }
        for rec in self.host_players.values_mut() {
            if rec.has_card {
                rec.marked_count = 1;
                rec.remaining_to_win = match self.mode {
                    BingoMode::LineOrDiagonal => 4,
                    BingoMode::FullCard => 24,
                };
            }
        }
        self.sync_host_self_record();
        self.rebuild_public_players();

        let msg = HostToClient::RoundReset {
            state: self.build_public_state(),
        };
        if let Ok(json) = serde_json::to_string(&msg) {
            self.peer.broadcast(&json);
        }
        self.persist_host_session(true);
        self.push_toast("info", "Nova rodada", "Cartelas renovadas no lobby. Pronto para iniciar!");
        render_now();
    }

    pub fn click_card_cell(&mut self, idx: usize) {
        if js_sys::Date::now() - self.last_swipe_ms < 250.0 {
            return;
        }
        if self.phase != GamePhase::Playing {
            if self.phase == GamePhase::Lobby {
                self.push_toast(
                    "info",
                    "Aguarde o início",
                    "A partida ainda não começou. Você pode trocar sua cartela no lobby.",
                );
            }
            return;
        }
        let Some(card) = self.my_card.as_mut() else {
            return;
        };
        match card.toggle_cell(idx, &self.drawn_numbers) {
            Ok(marked) => {
                self.invalid_cell_idx = None;
                audio::play_mark_sound(self.muted, marked);
                if self.role == Role::Host {
                    self.sync_host_self_record();
                    self.rebuild_public_players();
                    self.broadcast_state_sync();
                    self.persist_host_session(true);
                } else {
                    self.persist_player_session(true);
                    self.send_client_progress();
                }
                render_now();
            }
            Err(_) => {
                audio::play_invalid_sound(self.muted);
                self.invalid_cell_idx = Some(idx);
                render_now();
                schedule_timeout(550, move || {
                    with_app(|app| {
                        if app.invalid_cell_idx == Some(idx) {
                            app.invalid_cell_idx = None;
                            render_now();
                        }
                    });
                });
            }
        }
    }

    pub fn claim_bingo(&mut self) {
        if self.phase != GamePhase::Playing {
            return;
        }
        let Some(card) = self.my_card.clone() else {
            return;
        };

        if self.role == Role::Host {
            match card.check_win(&self.drawn_numbers, self.mode) {
                Some(win) => {
                    self.approve_winner(
                        self.my_id.clone(),
                        self.my_name.trim().to_string(),
                        win.pattern_label,
                        win.winning_indices,
                        card,
                    );
                }
                None => {
                    audio::play_invalid_sound(self.muted);
                    self.push_toast(
                        "warning",
                        "Ainda não deu Bingo",
                        format!("Complete: {} usando apenas números sorteados.", self.mode.label()),
                    );
                }
            }
            render_now();
        } else {
            let msg = ClientToHost::ClaimBingo {
                player_id: self.my_id.clone(),
                player_name: self.my_name.trim().to_string(),
                card,
            };
            if let Ok(json) = serde_json::to_string(&msg) {
                self.peer.send_to("host", &json);
            }
        }
    }

    fn approve_winner(
        &mut self,
        player_id: String,
        player_name: String,
        pattern_label: String,
        winning_indices: Vec<usize>,
        card: BingoCard,
    ) {
        self.auto_draw_gen += 1;
        self.auto_draw_secs = 0;
        self.roll_gen += 1;
        self.is_rolling = false;
        self.unseen_card_hit = false;
        self.phase = GamePhase::Finished;
        self.winner = Some(WinnerInfo {
            player_id,
            player_name: player_name.clone(),
            pattern_label: pattern_label.clone(),
            winning_indices,
            card,
        });
        let msg = HostToClient::BingoApproved {
            state: self.build_public_state(),
        };
        if let Ok(json) = serde_json::to_string(&msg) {
            self.peer.broadcast(&json);
        }
        self.persist_host_session(true);
        audio::play_bingo_fanfare(self.muted);
        audio::launch_confetti();
        self.push_toast(
            "success",
            "BINGO!",
            format!("{} venceu com {}!", player_name, pattern_label),
        );
    }

    fn persist_host_session(&mut self, auto_rejoin: bool) {
        if self.role != Role::Host || self.room_code.is_empty() {
            return;
        }
        let session = SavedHostSession {
            room_code: self.room_code.clone(),
            host_name: self.host_name.clone(),
            phase: self.phase,
            mode: self.mode,
            drawn_numbers: self.drawn_numbers.clone(),
            current_number: self.current_number,
            my_card: self.my_card.clone(),
            winner: self.winner.clone(),
            players: self.players.clone(),
            auto_rejoin,
            saved_at_ms: js_sys::Date::now(),
        };
        save_host_session(&session);
        self.resumable_host = Some(session);
    }

    fn persist_player_session(&self, auto_rejoin: bool) {
        if self.role != Role::Player || self.room_code.is_empty() {
            return;
        }
        let session = SavedPlayerSession {
            room_code: self.room_code.clone(),
            player_name: self.my_name.trim().to_string(),
            my_card: self.my_card.clone(),
            auto_rejoin,
            saved_at_ms: js_sys::Date::now(),
        };
        save_player_session(&session);
    }

    fn send_client_progress(&self) {
        if self.role != Role::Player {
            return;
        }
        if let Some(card) = self.my_card.as_ref() {
            let msg = ClientToHost::UpdateProgress {
                player_id: self.my_id.clone(),
                marked_count: card.marked_count(),
                remaining_to_win: card.remaining_to_win(&self.drawn_numbers, self.mode),
            };
            if let Ok(json) = serde_json::to_string(&msg) {
                self.peer.send_to("host", &json);
            }
        }
    }

    fn on_number_drawn_feedback(&mut self, num: u8) {
        let letter = letter_for(num);
        let has_card = self.my_card.is_some();
        let on_my_card = self
            .my_card
            .as_ref()
            .map(|c| c.contains_number(num))
            .unwrap_or(false);

        if on_my_card && self.room_tab != RoomTab::Card {
            self.unseen_card_hit = true;
        }

        let next_seq = self
            .last_draw_alert
            .as_ref()
            .map(|a| a.seq + 1)
            .unwrap_or(1);

        self.last_draw_alert = Some(DrawAlert {
            number: num,
            letter,
            on_my_card,
            has_card,
            seq: next_seq,
        });

        audio::play_draw_sound(self.muted, on_my_card);

        if is_document_hidden() {
            let body = if !has_card {
                format!("Número {}-{} sorteado!", letter, num)
            } else if on_my_card {
                format!("Você tem {}-{} na sua cartela!", letter, num)
            } else {
                format!("Saiu {}-{}.", letter, num)
            };
            audio::send_browser_notification(
                &format!("Bingo! Saiu {} - {:02}", letter, num),
                &body,
            );
        }
    }

    fn sync_host_self_record(&mut self) {
        if self.role != Role::Host {
            return;
        }
        let id = self.my_id.clone();
        let (has_card, marked_count, remaining_to_win) = match self.my_card.as_ref() {
            Some(c) => (
                true,
                c.marked_count(),
                c.remaining_to_win(&self.drawn_numbers, self.mode),
            ),
            None => (false, 0, 25),
        };
        self.host_players.insert(
            id.clone(),
            HostPlayerRecord {
                id,
                name: self.my_name.trim().to_string(),
                is_host: true,
                has_card,
                marked_count,
                remaining_to_win,
                connected: true,
            },
        );
    }

    fn rebuild_public_players(&mut self) {
        let mut list: Vec<PlayerSummary> = self
            .host_players
            .values()
            .map(|r| PlayerSummary {
                id: r.id.clone(),
                name: r.name.clone(),
                is_host: r.is_host,
                has_card: r.has_card,
                marked_count: r.marked_count,
                remaining_to_win: r.remaining_to_win,
                connected: r.connected,
            })
            .collect();
        list.sort_by(|a, b| {
            b.is_host
                .cmp(&a.is_host)
                .then_with(|| b.connected.cmp(&a.connected))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.players = list;
    }

    fn build_public_state(&self) -> PublicRoomState {
        PublicRoomState {
            room_code: self.room_code.clone(),
            host_name: self.host_name.clone(),
            phase: self.phase,
            mode: self.mode,
            drawn_numbers: self.drawn_numbers.clone(),
            current_number: self.current_number,
            players: self.players.clone(),
            winner: self.winner.clone(),
        }
    }

    fn broadcast_state_sync(&self) {
        let msg = HostToClient::StateSync {
            state: self.build_public_state(),
        };
        if let Ok(json) = serde_json::to_string(&msg) {
            self.peer.broadcast(&json);
        }
    }

    fn apply_public_state(&mut self, state: PublicRoomState) {
        self.room_code = state.room_code;
        self.host_name = state.host_name;
        self.phase = state.phase;
        self.mode = state.mode;
        self.drawn_numbers = state.drawn_numbers;
        self.current_number = state.current_number;
        self.players = state.players;
        self.winner = state.winner;
        if self.phase == GamePhase::Lobby && self.drawn_numbers.is_empty() {
            if let Some(card) = self.my_card.as_mut() {
                if card.marked_count() > 1 {
                    for i in 0..25 {
                        card.marked[i] = i == 12;
                    }
                    self.persist_player_session(true);
                }
            }
        }
    }
}

fn handle_host_incoming_message(peer_key: &str, raw: &str) {
    let Ok(msg) = serde_json::from_str::<ClientToHost>(raw) else {
        return;
    };
    with_app(|app| {
        if app.role != Role::Host {
            return;
        }
        match msg {
            ClientToHost::Join {
                player_id: _,
                name,
                has_card,
                marked_count,
                remaining_to_win,
            } => {
                let clean_name = if name.trim().is_empty() {
                    "Jogador".to_string()
                } else {
                    name.trim().to_string()
                };
                // Remove any previous record/connection with the same name when a player reconnects
                let stale_keys: Vec<String> = app
                    .host_players
                    .iter()
                    .filter(|(k, v)| {
                        k.as_str() != peer_key
                            && !v.is_host
                            && v.name.to_lowercase() == clean_name.to_lowercase()
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                for old_k in &stale_keys {
                    app.host_players.remove(old_k);
                    app.peer.remove_connection(old_k);
                }
                let is_returning = app.host_players.contains_key(peer_key) || !stale_keys.is_empty();
                app.host_players.insert(
                    peer_key.to_string(),
                    HostPlayerRecord {
                        id: peer_key.to_string(),
                        name: clean_name.clone(),
                        is_host: false,
                        has_card,
                        marked_count,
                        remaining_to_win,
                        connected: true,
                    },
                );
                app.rebuild_public_players();

                let welcome = HostToClient::Welcome {
                    state: app.build_public_state(),
                };
                if let Ok(json) = serde_json::to_string(&welcome) {
                    app.peer.send_to(peer_key, &json);
                }
                app.broadcast_state_sync();
                app.persist_host_session(true);
                if !is_returning {
                    app.push_toast("info", "Novo jogador", format!("{} entrou na sala!", clean_name));
                }
            }
            ClientToHost::UpdateProgress {
                player_id: _,
                marked_count,
                remaining_to_win,
            } => {
                if let Some(rec) = app.host_players.get_mut(peer_key) {
                    rec.marked_count = marked_count;
                    rec.remaining_to_win = remaining_to_win;
                }
                app.rebuild_public_players();
                app.broadcast_state_sync();
            }
            ClientToHost::ClaimBingo {
                player_id: _,
                player_name,
                card,
            } => {
                if app.phase != GamePhase::Playing {
                    return;
                }
                match card.check_win(&app.drawn_numbers, app.mode) {
                    Some(win) => {
                        app.approve_winner(
                            peer_key.to_string(),
                            player_name,
                            win.pattern_label,
                            win.winning_indices,
                            card,
                        );
                    }
                    None => {
                        let reject = HostToClient::BingoRejected {
                            reason: format!(
                                "Cartela ainda não completou '{}' com números já sorteados.",
                                app.mode.label()
                            ),
                        };
                        if let Ok(json) = serde_json::to_string(&reject) {
                            app.peer.send_to(peer_key, &json);
                        }
                    }
                }
            }
        }
    });
    render_now();
}

fn handle_client_incoming_message(raw: &str) {
    let Ok(msg) = serde_json::from_str::<HostToClient>(raw) else {
        return;
    };
    with_app(|app| {
        if app.role != Role::Player {
            return;
        }
        match msg {
            HostToClient::Welcome { state } | HostToClient::StateSync { state } => {
                app.apply_public_state(state);
                app.persist_player_session(true);
            }
            HostToClient::GameStarted { state } => {
                app.apply_public_state(state);
                app.last_draw_alert = None;
                app.is_rolling = false;
                app.roll_gen += 1;
                app.unseen_card_hit = false;
                app.room_tab = RoomTab::Card;
                app.persist_player_session(true);
                app.push_toast(
                    "success",
                    "O jogo começou!",
                    format!("Modo: {}. Sua cartela está pronta!", app.mode.label()),
                );
            }
            HostToClient::DrawRolling { duration_ms } => {
                app.is_rolling = true;
                app.roll_gen += 1;
                let gen = app.roll_gen;
                audio::play_tick_sound(app.muted, 0.0);
                schedule_roll_step(gen, 0, duration_ms, None);
            }
            HostToClient::NumberDrawn {
                number,
                drawn_numbers,
            } => {
                app.roll_gen += 1;
                app.is_rolling = false;
                app.drawn_numbers = drawn_numbers;
                app.current_number = Some(number);
                app.on_number_drawn_feedback(number);
            }
            HostToClient::RoundReset { state } => {
                app.apply_public_state(state);
                app.last_draw_alert = None;
                app.roll_gen += 1;
                app.is_rolling = false;
                app.unseen_card_hit = false;
                app.my_card = Some(BingoCard::generate());
                app.persist_player_session(true);
                app.send_client_progress();
                app.push_toast(
                    "info",
                    "Nova rodada!",
                    "Você recebeu uma nova cartela. Aguarde o início.",
                );
            }
            HostToClient::BingoApproved { state } => {
                app.apply_public_state(state);
                app.roll_gen += 1;
                app.is_rolling = false;
                audio::play_bingo_fanfare(app.muted);
                audio::launch_confetti();
                if let Some(w) = app.winner.as_ref() {
                    app.push_toast(
                        "success",
                        "BINGO!",
                        format!("{} venceu ({})!", w.player_name, w.pattern_label),
                    );
                }
            }
            HostToClient::BingoRejected { reason } => {
                audio::play_invalid_sound(app.muted);
                app.push_toast("warning", "Bingo recusado", reason);
            }
            HostToClient::Error { message } => {
                app.push_toast("error", "Aviso da sala", message);
            }
        }
    });
    render_now();
}

fn schedule_host_watchdog(gen: u64) {
    schedule_timeout(10_000, move || {
        let keep_watching = with_app(|app| {
            if app.role != Role::Host || app.view != AppView::Room || app.host_retry_gen != gen {
                return false;
            }
            if !is_document_hidden() {
                if !app.peer.is_active() {
                    app.is_resuming_host = true;
                    app.start_host_peer(true);
                    return false;
                } else if app.peer.is_disconnected() {
                    app.connected_to_host = false;
                    app.peer.reconnect_if_disconnected();
                    render_now();
                }
            }
            true
        })
        .unwrap_or(false);

        if keep_watching {
            schedule_host_watchdog(gen);
        }
    });
}

fn schedule_host_signaling_reconnect(gen: u64, attempt: u8) {
    if attempt >= 20 {
        return;
    }
    let delay = if attempt < 4 { 1200 } else { 2800 };
    schedule_timeout(delay, move || {
        let should_continue = with_app(|app| {
            if app.role != Role::Host || app.view != AppView::Room || app.host_retry_gen != gen {
                return false;
            }
            if !app.peer.is_active() {
                app.is_resuming_host = true;
                app.start_host_peer(true);
                return false;
            }
            if app.peer.is_disconnected() {
                app.peer.reconnect_if_disconnected();
                return true;
            }
            false
        })
        .unwrap_or(false);

        if should_continue {
            schedule_host_signaling_reconnect(gen, attempt + 1);
        }
    });
}

fn schedule_player_reconnect(gen: u64, attempt: u8) {
    if attempt >= 60 {
        return;
    }
    let delay = if attempt < 15 { 2000 } else { 4000 };
    schedule_timeout(delay, move || {
        let should_retry = with_app(|app| {
            if app.role != Role::Player
                || app.view != AppView::Room
                || app.connected_to_host
                || app.player_reconnect_gen != gen
            {
                return false;
            }
            if !app.peer.is_active() {
                app.start_player_peer(true);
                return true;
            }
            if app.peer.is_disconnected() {
                app.peer.reconnect_if_disconnected();
                return true;
            }
            let host_peer_id = room_code_to_peer_id(&app.room_code);
            app.connect_player_to_host(&host_peer_id, true);
            true
        })
        .unwrap_or(false);

        if should_retry {
            schedule_player_reconnect(gen, attempt + 1);
        }
    });
}

fn schedule_roll_step(gen: u64, elapsed_ms: u32, total_ms: u32, target_num: Option<u8>) {
    let progress = (elapsed_ms as f32 / total_ms.max(1) as f32).clamp(0.0, 1.0);
    // Decelerate from 85ms to 175ms for realistic cage-tumbling rhythm
    let step_ms = (85.0 + progress * progress * 90.0).round() as u32;
    let next_elapsed = elapsed_ms + step_ms;

    schedule_timeout(step_ms as i32, move || {
        enum Action {
            Continue,
            FinishHost(u8),
            Stop,
        }

        let action = with_app(|app| {
            if app.roll_gen != gen || app.phase != GamePhase::Playing || !app.is_rolling {
                return Action::Stop;
            }
            if next_elapsed >= total_ms {
                if let Some(num) = target_num {
                    return Action::FinishHost(num);
                }
            }
            audio::play_tick_sound(app.muted, progress);
            Action::Continue
        })
        .unwrap_or(Action::Stop);

        match action {
            Action::Continue => {
                schedule_roll_step(gen, next_elapsed, total_ms, target_num);
            }
            Action::FinishHost(num) => {
                with_app(|app| {
                    if app.roll_gen == gen && app.phase == GamePhase::Playing {
                        app.finish_host_draw(num);
                    }
                });
            }
            Action::Stop => {}
        }
    });
}

fn schedule_auto_draw(secs: u32, gen: u64) {
    schedule_timeout((secs * 1000) as i32, move || {
        with_app(|app| {
            if app.role == Role::Host
                && app.phase == GamePhase::Playing
                && app.auto_draw_secs == secs
                && app.auto_draw_gen == gen
                && !app.is_rolling
            {
                app.draw_number();
            }
        });
    });
}

pub fn schedule_timeout<F: FnOnce() + 'static>(ms: i32, cb: F) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let closure = Closure::once_into_js(cb);
    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
        closure.unchecked_ref(),
        ms,
    );
}

fn is_document_hidden() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .map(|d| d.hidden())
        .unwrap_or(false)
}

fn clean_room_code_token(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches('?')
        .trim_start_matches('#')
        .trim_start_matches('/');
    let code: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_uppercase();
    if (4..=10).contains(&code.len()) {
        Some(code)
    } else {
        None
    }
}

pub fn parse_room_code_from_parts(search: &str, hash: &str) -> Option<String> {
    let hash_clean = hash.trim().trim_start_matches('#').trim_start_matches('/');
    if !hash_clean.is_empty() {
        for part in hash_clean.split('&') {
            if let Some((k, v)) = part.split_once('=') {
                if k.eq_ignore_ascii_case("sala") || k.eq_ignore_ascii_case("room") {
                    if let Some(code) = clean_room_code_token(v) {
                        return Some(code);
                    }
                } else if v.is_empty() {
                    if let Some(code) = clean_room_code_token(k) {
                        return Some(code);
                    }
                }
            } else if let Some(code) = clean_room_code_token(part) {
                return Some(code);
            }
        }
    }

    let search_clean = search.trim().trim_start_matches('?');
    if !search_clean.is_empty() {
        for part in search_clean.split('&') {
            if let Some((k, v)) = part.split_once('=') {
                if k.eq_ignore_ascii_case("sala") || k.eq_ignore_ascii_case("room") {
                    if let Some(code) = clean_room_code_token(v) {
                        return Some(code);
                    }
                }
            }
        }
        for part in search_clean.split('&') {
            if let Some((k, v)) = part.split_once('=') {
                if v.is_empty() {
                    if let Some(code) = clean_room_code_token(k) {
                        return Some(code);
                    }
                }
            } else if let Some(code) = clean_room_code_token(part) {
                return Some(code);
            }
        }
    }

    None
}

fn load_room_from_url() -> Option<String> {
    let window = web_sys::window()?;
    let loc = window.location();
    let search = loc.search().unwrap_or_default();
    let hash = loc.hash().unwrap_or_default();
    parse_room_code_from_parts(&search, &hash)
}

fn load_saved_name() -> Option<String> {
    let storage = web_sys::window()?.local_storage().ok()??;
    storage.get_item("bingo_wasm_name").ok()?
}

fn save_name(name: &str) {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok()).flatten() {
        let _ = storage.set_item("bingo_wasm_name", name);
    }
}

const HOST_SESSION_KEY: &str = "bingo_wasm_host_session_v1";
const PLAYER_SESSION_KEY: &str = "bingo_wasm_player_session_v1";
const SESSION_MAX_AGE_MS: f64 = 4.0 * 3600.0 * 1000.0;

fn load_host_session() -> Option<SavedHostSession> {
    let storage = web_sys::window()?.local_storage().ok()??;
    let raw = storage.get_item(HOST_SESSION_KEY).ok()??;
    let parsed: SavedHostSession = serde_json::from_str(&raw).ok()?;
    if parsed.room_code.is_empty() || js_sys::Date::now() - parsed.saved_at_ms > SESSION_MAX_AGE_MS {
        let _ = storage.remove_item(HOST_SESSION_KEY);
        return None;
    }
    Some(parsed)
}

fn save_host_session(session: &SavedHostSession) {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok()).flatten() {
        if let Ok(json) = serde_json::to_string(session) {
            let _ = storage.set_item(HOST_SESSION_KEY, &json);
        }
    }
}

fn clear_host_session() {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok()).flatten() {
        let _ = storage.remove_item(HOST_SESSION_KEY);
    }
}

fn load_player_session() -> Option<SavedPlayerSession> {
    let storage = web_sys::window()?.local_storage().ok()??;
    let raw = storage.get_item(PLAYER_SESSION_KEY).ok()??;
    let parsed: SavedPlayerSession = serde_json::from_str(&raw).ok()?;
    if parsed.room_code.is_empty() || js_sys::Date::now() - parsed.saved_at_ms > SESSION_MAX_AGE_MS {
        let _ = storage.remove_item(PLAYER_SESSION_KEY);
        return None;
    }
    Some(parsed)
}

fn save_player_session(session: &SavedPlayerSession) {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok()).flatten() {
        if let Ok(json) = serde_json::to_string(session) {
            let _ = storage.set_item(PLAYER_SESSION_KEY, &json);
        }
    }
}

fn clear_player_session() {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok()).flatten() {
        let _ = storage.remove_item(PLAYER_SESSION_KEY);
    }
}

pub fn share_url_for_room(room_code: &str) -> String {
    let Some(window) = web_sys::window() else {
        return format!("?{}", room_code);
    };
    let loc = window.location();
    let origin = loc.origin().unwrap_or_default();
    let mut pathname = loc.pathname().unwrap_or_else(|_| "/".to_string());
    if pathname.ends_with("index.html") {
        pathname.truncate(pathname.len() - "index.html".len());
    }
    if !pathname.ends_with('/') {
        pathname.push('/');
    }
    format!("{}{}?{}", origin, pathname, room_code)
}

pub fn copy_text_to_clipboard(text: &str) {
    if let Some(window) = web_sys::window() {
        let clipboard = window.navigator().clipboard();
        let _ = clipboard.write_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::parse_room_code_from_parts;

    #[test]
    fn parses_bare_query_hash_and_legacy_room_urls() {
        assert_eq!(parse_room_code_from_parts("?7K9M2P", ""), Some("7K9M2P".to_string()));
        assert_eq!(
            parse_room_code_from_parts("?7k9m2p&fbclid=abc123", ""),
            Some("7K9M2P".to_string())
        );
        assert_eq!(parse_room_code_from_parts("", "#7K9M2P"), Some("7K9M2P".to_string()));
        assert_eq!(parse_room_code_from_parts("", "#/7k9m2p"), Some("7K9M2P".to_string()));
        assert_eq!(
            parse_room_code_from_parts("?sala=7K9M2P", ""),
            Some("7K9M2P".to_string())
        );
        assert_eq!(parse_room_code_from_parts("?v=123456", ""), None);
        assert_eq!(parse_room_code_from_parts("", ""), None);
    }
}
