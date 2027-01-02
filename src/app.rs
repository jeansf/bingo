use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::audio;
use crate::bingo::{
    draw_next_number, generate_room_code, letter_for, shuffle, BingoCard, BingoMode, GamePhase,
};
use crate::deal::{deal_card, same_card};
use crate::marker::Marker;
use crate::link::{Link, LinkAction, FREEZE_GAP_MS};
use crate::peer::{connection_peer_id, room_code_to_peer_id, PeerBridge};
use crate::platform;
use crate::protocol::{
    ClientToHost, HostToClient, PlayerSummary, PublicRoomState, WinnerInfo, PROTOCOL_VERSION,
};
use crate::roster::{resolve_join, RosterEntry};

/// Teto da espera entre tentativas de reconexão.
const PLAYER_BACKOFF_CAP_MS: f64 = 12_000.0;
const HOST_BACKOFF_CAP_MS: f64 = 6_000.0;
/// Quanto tentar criar/entrar antes de devolver um erro na tela inicial.
const FIRST_CONNECT_DEADLINE_MS: f64 = 25_000.0;
/// Silêncio até o dono mostrar o jogador como offline, e até descartar o canal.
const PLAYER_OFFLINE_MS: f64 = 14_000.0;
const PLAYER_DROP_MS: f64 = 90_000.0;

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
    /// Números da cartela, para as próximas não empatarem com ela. `None` em abas antigas.
    pub numbers: Option<[u8; 25]>,
    pub connected: bool,
    pub client_id: String,
    pub ping_ms: Option<u32>,
    pub last_seen_ms: f64,
    /// Só quem já mandou um Ping pode ser dado como offline por silêncio.
    pub heartbeat: bool,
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
    #[serde(default)]
    pub client_id: String,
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
    /// A cartela na mão é provisória: a de verdade está vindo do dono.
    pub awaiting_card: bool,
    /// Versão do protocolo do dono; 0 até a primeira resposta.
    pub host_protocol: u8,

    // Resilience & reconnect state
    pub resumable_host: Option<SavedHostSession>,
    pub client_id: String,
    pub link: Link,
    /// Invalida o relógio de rede de salas anteriores.
    pub net_gen: u64,
    pub net_last_tick_ms: f64,
    pub first_connect_deadline_ms: f64,
    pub room_not_found_count: u8,
    pub announce_resume: bool,
    pub sync_queued: bool,
    /// BINGO! gritado sem conexão; é reenviado assim que o canal voltar.
    pub pending_claim: bool,
    pub replaced: bool,
    pub host_left: bool,

    // UI & UX state
    pub connecting: bool,
    pub home_error: Option<String>,
    pub muted: bool,
    pub auto_draw_secs: u32, // 0 = manual, 5 or 8 = auto
    pub auto_draw_gen: u64,
    pub is_rolling: bool,
    /// Bola no trilho e o instante (ms) em que saiu do globo. Só vale com `is_rolling`.
    pub rail_ball: Option<(u8, f64)>,
    /// Instante (ms) em que o globo para de girar com o bico para baixo.
    pub globe_stops_at: f64,
    pub roll_gen: u64,
    pub opening_gen: u64,
    pub unseen_card_hit: bool,
    pub marker: Marker,
    pub last_draw_alert: Option<DrawAlert>,
    pub invalid_cell_idx: Option<usize>,
    /// Casa recém-marcada, consumida pelo próximo render para soltar a ficha só uma vez.
    pub fresh_mark: std::cell::Cell<Option<usize>>,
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

    let client_id = platform::client_id(auto_player.as_ref().map(|p| p.client_id.clone()));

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
        client_id,
        link: Link::default(),
        net_gen: 0,
        net_last_tick_ms: 0.0,
        first_connect_deadline_ms: 0.0,
        room_not_found_count: 0,
        announce_resume: false,
        sync_queued: false,
        pending_claim: false,
        awaiting_card: false,
        host_protocol: 0,
        replaced: false,
        host_left: false,
        connecting: false,
        home_error: None,
        muted: false,
        auto_draw_secs: 0,
        auto_draw_gen: 0,
        is_rolling: false,
        rail_ball: None,
        globe_stops_at: 0.0,
        roll_gen: 0,
        opening_gen: 0,
        unseen_card_hit: false,
        marker: Marker::load(),
        last_draw_alert: None,
        invalid_cell_idx: None,
        fresh_mark: std::cell::Cell::new(None),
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

    platform::on_wide_change(render_now);

    let offline_cb = Closure::wrap(Box::new(render_now) as Box<dyn FnMut()>);
    let _ = window.add_event_listener_with_callback("offline", offline_cb.as_ref().unchecked_ref());
    offline_cb.forget();

    // Só `pagehide`: `beforeunload` também dispara em navegações canceladas e derrubava a sala.
    // Se a página voltar do bfcache, `pageshow` refaz a conexão.
    let hide_cb = Closure::wrap(Box::new(move || {
        with_app(|app| {
            app.peer.destroy();
            app.link.dropped(js_sys::Date::now());
        });
    }) as Box<dyn FnMut()>);
    let _ = window.add_event_listener_with_callback("pagehide", hide_cb.as_ref().unchecked_ref());
    hide_cb.forget();

    let hash_cb = Closure::wrap(Box::new(move || {
        if let Some(code) = load_room_from_url() {
            let changed = with_app(|app| {
                if app.view == AppView::Home && !app.connecting {
                    app.join_code_input = code;
                    app.home_tab = HomeTab::Join;
                    app.home_error = None;
                    true
                } else {
                    // Abriram o convite de outra sala nesta aba: trocar só o `#` não recarrega.
                    if code != app.room_code {
                        if let Some(window) = web_sys::window() {
                            let _ = window.location().reload();
                        }
                    }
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
    // O PeerJS pode emitir eventos de forma síncrona enquanto o App já está emprestado.
    // Perder um evento desses é recuperável pelo relógio de rede; um panic não é.
    let Ok(mut borrow) = rc.try_borrow_mut() else {
        web_sys::console::warn_1(&JsValue::from_str("Evento reentrante ignorado"));
        return None;
    };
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

    /// Abas na ordem em que aparecem. Antes da partida o jogador não tem bolas para ver.
    pub fn room_tabs(&self) -> &'static [RoomTab] {
        match (self.role, self.phase) {
            // Sem cartela não há o que mostrar nessa aba.
            (Role::Host, _) if self.my_card.is_none() => &[RoomTab::Draw, RoomTab::Players],
            (Role::Host, _) => &[RoomTab::Draw, RoomTab::Card, RoomTab::Players],
            (_, GamePhase::Lobby) => &[RoomTab::Card, RoomTab::Players],
            _ => &[RoomTab::Card, RoomTab::Draw, RoomTab::Players],
        }
    }

    /// Aba visível: a escolhida, ou a primeira se ela não existir nesta fase.
    pub fn current_tab(&self) -> RoomTab {
        let tabs = self.room_tabs();
        if tabs.contains(&self.room_tab) {
            self.room_tab
        } else {
            tabs[0]
        }
    }

    /// A cartela está à vista agora? Em telas largas ela nunca sai da mesa.
    fn card_visible(&self) -> bool {
        self.current_tab() == RoomTab::Card || platform::is_wide()
    }

    pub fn set_marker(&mut self, marker: Marker) {
        self.marker = marker;
        marker.save();
        audio::play_mark_sound(self.muted, true);
        render_now();
    }

    pub fn set_room_tab(&mut self, tab: RoomTab) {
        let current = self.current_tab();
        if current != tab {
            let order = self.room_tabs();
            let old_idx = order.iter().position(|&t| t == current).unwrap_or(0);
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
        let order = self.room_tabs();
        let current = self.current_tab();
        let idx = order.iter().position(|&t| t == current).unwrap_or(0) as i32;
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
                self.notif_request_in_flight = false;
                render_now();
            }
            "denied" => {
                self.push_toast(
                    "warning",
                    "Notificações bloqueadas",
                    "Para receber alertas, libere as notificações deste site nas configurações do navegador.",
                );
            }
            "unsupported" => {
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
                audio::request_notification_permission_with(|_| {
                    with_app(|app| {
                        app.notif_request_in_flight = false;
                    });
                    render_now();
                });
            }
        }
    }

    fn maybe_prompt_notifications_on_enter(&mut self) {
        if audio::notification_permission_state() == "default" && !self.notif_request_in_flight {
            self.notif_request_in_flight = true;
            audio::request_notification_permission_with(|_| {
                with_app(|app| {
                    app.notif_request_in_flight = false;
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

        // O padrão é só apresentar; a cartela se pega na sala de espera.
        self.my_card = None;

        render_now();
        self.start_networking(false);
    }

    pub fn resume_host_room(&mut self) {
        let Some(saved) = self.resumable_host.clone().or_else(load_host_session) else {
            return;
        };
        self.home_error = None;
        self.connecting = true;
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
                        numbers: None,
                        connected: false,
                        client_id: String::new(),
                        ping_ms: None,
                        last_seen_ms: 0.0,
                        heartbeat: false,
                    },
                );
            }
        }
        self.view = AppView::Room;
        show_room_in_url(Some(&self.room_code));
        render_now();
        self.start_networking(true);
    }

    pub fn discard_resumable_host(&mut self) {
        self.resumable_host = None;
        clear_host_session();
        render_now();
    }

    pub fn is_connected(&self) -> bool {
        self.link.is_online()
    }

    /// Liga o relógio de rede da sala atual. Todas as conexões e reconexões partem dele.
    fn start_networking(&mut self, resuming: bool) {
        let now = js_sys::Date::now();
        self.peer.destroy();
        self.link.reset();
        self.net_gen += 1;
        self.net_last_tick_ms = now;
        self.first_connect_deadline_ms = now + FIRST_CONNECT_DEADLINE_MS;
        self.room_not_found_count = 0;
        self.announce_resume = resuming;
        self.pending_claim = false;
        self.replaced = false;
        self.host_left = false;
        platform::keep_screen_awake();
        schedule_net_tick(self.net_gen, 0);
    }

    fn on_foreground_or_online(&mut self) {
        if self.role == Role::None {
            return;
        }
        platform::keep_screen_awake();
        if self.replaced {
            return;
        }
        self.link.hurry(js_sys::Date::now());
        self.net_tick();
    }

    /// Um passo do relógio de rede (1x por segundo enquanto houver sala).
    fn net_tick(&mut self) {
        if self.replaced {
            return;
        }
        let now = js_sys::Date::now();
        let rand = js_sys::Math::random();
        match self.role {
            Role::None => return,
            Role::Host => {
                if self.link.is_online() && self.peer.is_disconnected() {
                    self.link.dropped(now);
                    render_now();
                }
                if let LinkAction::Connect { .. } = self.link.tick(now, HOST_BACKOFF_CAP_MS, rand) {
                    self.open_host_signaling();
                }
                self.sweep_silent_players(now);
            }
            Role::Player => match self.link.tick(now, PLAYER_BACKOFF_CAP_MS, rand) {
                LinkAction::Connect { fresh } => self.connect_as_player(fresh),
                LinkAction::Ping => {
                    self.send_to_host(&ClientToHost::Ping {
                        t: now,
                        rtt_ms: self.link.rtt_ms,
                    });
                }
                LinkAction::Dead => {
                    self.peer.remove_connection("host");
                    self.on_host_channel_lost();
                }
                LinkAction::Wait => {}
            },
        }
        self.net_last_tick_ms = now;

        if self.view == AppView::Home && self.connecting && now > self.first_connect_deadline_ms {
            let msg = if !platform::is_browser_online() {
                "Você está sem internet. Verifique a conexão e tente novamente.".to_string()
            } else if self.role == Role::Host {
                "Não foi possível falar com o servidor de salas. Tente novamente em instantes."
                    .to_string()
            } else {
                format!(
                    "Não foi possível conectar à sala {}. Confira se o dono está com a sala aberta e tente novamente.",
                    self.room_code
                )
            };
            self.abort_first_connect(msg);
        }
    }

    /// Desiste de criar/entrar e volta para a tela inicial com uma explicação.
    fn abort_first_connect(&mut self, message: String) {
        self.net_gen += 1;
        self.peer.destroy();
        self.link.reset();
        self.connecting = false;
        self.role = Role::None;
        self.view = AppView::Home;
        self.home_error = Some(message);
        platform::release_screen();
        render_now();
    }

    fn fail_attempt(&mut self) {
        let cap = if self.role == Role::Host {
            HOST_BACKOFF_CAP_MS
        } else {
            PLAYER_BACKOFF_CAP_MS
        };
        self.link
            .attempt_failed(js_sys::Date::now(), cap, js_sys::Math::random());
    }

    /// (Re)abre a sinalização do dono. Os canais já abertos com jogadores não dependem dela,
    /// então só recriamos o Peer quando não há nenhum canal a perder.
    fn open_host_signaling(&mut self) {
        if self.peer.is_active() && (self.peer.is_disconnected() || self.peer.has_connections()) {
            self.peer.reconnect_signaling();
        } else {
            self.start_host_peer();
        }
    }

    fn sweep_silent_players(&mut self, now: f64) {
        // Se fomos nós que congelamos, ninguém teve como dar sinal de vida.
        let was_frozen = now - self.net_last_tick_ms > FREEZE_GAP_MS;
        let mut changed = false;
        let mut to_drop = Vec::new();
        for (key, rec) in self.host_players.iter_mut() {
            if rec.is_host || !rec.heartbeat {
                continue;
            }
            if was_frozen {
                rec.last_seen_ms = now;
            }
            let silence = now - rec.last_seen_ms;
            if rec.connected && silence > PLAYER_OFFLINE_MS {
                rec.connected = false;
                changed = true;
            }
            if silence > PLAYER_DROP_MS {
                rec.heartbeat = false;
                to_drop.push(key.clone());
            }
        }
        for key in to_drop {
            self.peer.remove_connection(&key);
        }
        if changed {
            self.players_changed();
        }
    }

    /// Atualiza a lista pública e agenda um único StateSync para rajadas de mudanças
    /// (vários jogadores marcando ao mesmo tempo gerariam N² mensagens).
    fn players_changed(&mut self) {
        self.rebuild_public_players();
        self.persist_host_session(true);
        render_now();
        if self.sync_queued {
            return;
        }
        self.sync_queued = true;
        schedule_timeout(200, || {
            with_app(|app| {
                app.sync_queued = false;
                if app.role == Role::Host {
                    app.broadcast_state_sync();
                }
            });
        });
    }

    fn start_host_peer(&mut self) {
        let peer_id = room_code_to_peer_id(&self.room_code);
        let res = self.peer.start_peer(
            Some(&peer_id),
            |assigned_id| {
                with_app(|app| app.on_host_signaling_open(assigned_id));
                render_now();
            },
            |conn| {
                let key = connection_peer_id(&conn);
                with_app(|app| {
                    app.peer.attach_connection_handlers(
                        key,
                        conn,
                        |_| {},
                        |peer_key, raw| handle_host_incoming_message(&peer_key, &raw),
                        |peer_key| {
                            with_app(|app| {
                                app.peer.remove_connection(&peer_key);
                                if let Some(rec) = app.host_players.get_mut(&peer_key) {
                                    rec.connected = false;
                                    rec.ping_ms = None;
                                }
                                app.players_changed();
                            });
                        },
                        |_, _| {},
                    );
                });
            },
            || {
                with_app(|app| {
                    if app.role == Role::Host {
                        if app.link.is_online() {
                            app.link.dropped(js_sys::Date::now());
                        } else {
                            app.fail_attempt();
                        }
                    }
                });
                render_now();
            },
            |err_type, err_msg| {
                with_app(|app| app.on_host_peer_error(&err_type, err_msg));
                render_now();
            },
        );
        if let Err(e) = res {
            self.on_host_peer_error("browser-incompatible", e);
        }
    }

    fn on_host_signaling_open(&mut self, assigned_id: String) {
        if self.role != Role::Host {
            return;
        }
        self.link.opened(js_sys::Date::now());
        self.my_id = assigned_id;
        self.connecting = false;
        self.view = AppView::Room;
        show_room_in_url(Some(&self.room_code));
        self.sync_host_self_record();
        self.rebuild_public_players();
        self.persist_host_session(true);
        self.announce_resume = false;
    }

    fn on_host_peer_error(&mut self, err_type: &str, err_msg: String) {
        if self.role != Role::Host {
            return;
        }
        match err_type {
            // Erros de uma conexão específica não afetam a sinalização da sala.
            "peer-unavailable" | "webrtc" if self.link.is_online() => {}
            "browser-incompatible" | "ssl-unavailable" | "invalid-id" | "invalid-key" => {
                if self.view == AppView::Home {
                    self.abort_first_connect(format!("Não foi possível criar a sala: {err_msg}"));
                } else {
                    self.fail_attempt();
                    self.connecting = false;
                    self.push_toast("error", "Erro na conexão", err_msg);
                }
            }
            "unavailable-id" if self.view == AppView::Home => {
                // Código já usado por outra sala no mundo: sorteia outro e segue.
                self.room_code = generate_room_code();
                self.peer.destroy();
                self.fail_attempt();
            }
            // Ao recarregar a página, o servidor ainda pode segurar o id antigo por instantes.
            _ => self.fail_attempt(),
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
        self.role = Role::Player;
        self.room_tab = RoomTab::Card;
        self.room_code = clean_code.clone();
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
        self.take_saved_card(preserved_card);
        render_now();
        self.start_networking(false);
    }

    /// Quem já tem cartela nesta sala fica com ela; quem chega agora recebe uma do dono.
    fn take_saved_card(&mut self, saved: Option<BingoCard>) {
        self.host_protocol = 0;
        self.awaiting_card = saved.is_none();
        self.my_card = saved.or_else(|| Some(BingoCard::generate()));
    }

    fn resume_player_session(&mut self, ps: SavedPlayerSession) {
        self.home_error = None;
        self.connecting = true;
        self.role = Role::Player;
        self.room_tab = RoomTab::Card;
        self.room_code = ps.room_code;
        self.my_name = ps.player_name;
        self.take_saved_card(ps.my_card);
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.is_rolling = false;
        self.roll_gen += 1;
        self.unseen_card_hit = false;
        self.view = AppView::Room;
        show_room_in_url(Some(&self.room_code));
        render_now();
        self.start_networking(true);
    }

    /// Botão "Reconectar" (ou "Usar aqui", quando outra aba assumiu a cartela).
    pub fn manual_reconnect(&mut self) {
        if self.role == Role::None || self.view != AppView::Room {
            return;
        }
        self.replaced = false;
        self.link.hurry(js_sys::Date::now());
        self.net_tick();
        render_now();
    }

    /// Uma tentativa de chegar ao dono. O resultado volta por `on_host_channel_open`
    /// ou por `fail_attempt`; quem decide quando tentar de novo é o `Link`.
    fn connect_as_player(&mut self, fresh: bool) {
        if fresh || !self.peer.is_signaling_open() {
            self.start_player_peer();
        } else {
            self.open_host_channel();
        }
    }

    fn start_player_peer(&mut self) {
        let res = self.peer.start_peer(
            None,
            |assigned_id| {
                with_app(|app| {
                    if app.role == Role::Player && !app.link.is_online() {
                        app.my_id = assigned_id;
                        app.open_host_channel();
                    }
                });
            },
            |_| {},
            || {
                with_app(|app| {
                    // Com o canal P2P aberto, a sinalização não faz falta.
                    if app.role == Role::Player && !app.link.is_online() {
                        app.fail_attempt();
                    }
                });
            },
            |err_type, err_msg| {
                with_app(|app| app.on_player_peer_error(&err_type, err_msg));
            },
        );
        if let Err(e) = res {
            self.on_player_peer_error("browser-incompatible", e);
        }
    }

    fn on_player_peer_error(&mut self, err_type: &str, err_msg: String) {
        if self.role != Role::Player || self.link.is_online() {
            return;
        }
        let joining = self.view == AppView::Home;
        match err_type {
            "browser-incompatible" | "ssl-unavailable" | "invalid-id" | "invalid-key" if joining => {
                self.abort_first_connect(format!("Erro ao conectar: {err_msg}"));
            }
            "peer-unavailable" if joining => {
                self.room_not_found_count += 1;
                if self.room_not_found_count >= 2 {
                    self.abort_first_connect(format!(
                        "Sala {} não encontrada. Confira o código e se o dono está com a sala aberta.",
                        self.room_code
                    ));
                } else {
                    self.fail_attempt();
                }
            }
            _ => self.fail_attempt(),
        }
    }

    fn open_host_channel(&mut self) {
        let host_peer_id = room_code_to_peer_id(&self.room_code);
        let Ok(conn) = self.peer.connect_to(&host_peer_id) else {
            self.fail_attempt();
            return;
        };
        self.peer.attach_connection_handlers(
            "host".to_string(),
            conn,
            |_| {
                with_app(|app| app.on_host_channel_open());
                render_now();
            },
            |_, raw| handle_client_incoming_message(&raw),
            |_| {
                with_app(|app| app.on_host_channel_lost());
            },
            |_, _| {
                // Negociação ICE falhou antes de abrir; depois de aberto, "close" cuida disso.
                with_app(|app| {
                    if app.role == Role::Player && !app.link.is_online() {
                        app.fail_attempt();
                    }
                });
            },
        );
    }

    fn on_host_channel_open(&mut self) {
        if self.role != Role::Player {
            return;
        }
        let returning = self.view == AppView::Room;
        self.link.opened(js_sys::Date::now());
        self.connecting = false;
        self.host_left = false;
        self.view = AppView::Room;
        show_room_in_url(Some(&self.room_code));
        self.persist_player_session(true);
        let card = self.my_card.as_ref();
        self.send_to_host(&ClientToHost::Join {
            player_id: self.my_id.clone(),
            name: self.my_name.trim().to_string(),
            has_card: card.is_some(),
            marked_count: card.map(|c| c.marked_count()).unwrap_or(0),
            remaining_to_win: card
                .map(|c| c.remaining_to_win(&self.drawn_numbers, self.mode))
                .unwrap_or(25),
            client_id: self.client_id.clone(),
            numbers: self.settled_numbers(),
            wants_card: self.awaiting_card,
        });
        self.announce_resume = returning;
    }

    fn on_host_channel_lost(&mut self) {
        if self.role != Role::Player {
            return;
        }
        if !self.link.is_online() {
            self.fail_attempt();
            return;
        }
        self.link.dropped(js_sys::Date::now());
        self.stop_rolling();
        render_now();
    }

    /// Primeiro estado completo depois de (re)conectar.
    fn on_welcome(&mut self, state: PublicRoomState) {
        if state.protocol >= 2 {
            self.link.enable_heartbeat();
        }
        let missed: Vec<u8> = state
            .drawn_numbers
            .iter()
            .skip(self.drawn_numbers.len())
            .copied()
            .collect();
        self.stop_rolling();
        self.apply_public_state(state);
        self.persist_player_session(true);
        // O Join foi enviado antes de conhecermos os números sorteados.
        self.send_client_progress();

        if std::mem::take(&mut self.announce_resume) {
            let on_card = missed
                .iter()
                .filter(|&&n| self.my_card.as_ref().is_some_and(|c| c.contains_number(n)))
                .count();
            if on_card > 0 && !self.card_visible() {
                self.unseen_card_hit = true;
            }
            // O banner some sozinho; só vale avisar se a pessoa tem números para conferir.
            if on_card > 0 {
                self.push_toast(
                    "success",
                    "Confira sua cartela",
                    format!("Saíram {on_card} número(s) seus enquanto você estava fora."),
                );
            }
        }
        if std::mem::take(&mut self.pending_claim) {
            self.claim_bingo();
        }
    }

    fn stop_rolling(&mut self) {
        self.is_rolling = false;
        self.roll_gen += 1;
    }

    fn send_to_host(&self, msg: &ClientToHost) -> bool {
        serde_json::to_string(msg)
            .map(|json| self.peer.send_to("host", &json))
            .unwrap_or(false)
    }

    pub fn leave_room(&mut self) {
        if self.role == Role::Host {
            self.persist_host_session(false);
            self.broadcast(&HostToClient::HostLeft);
            show_room_in_url(None);
        } else if self.role == Role::Player {
            clear_player_session();
            self.send_to_host(&ClientToHost::Leave);
        }
        self.auto_draw_gen += 1;
        self.auto_draw_secs = 0;
        self.roll_gen += 1;
        self.net_gen += 1;
        self.is_rolling = false;
        self.unseen_card_hit = false;
        // Dá tempo de o aviso de saída chegar aos outros.
        self.peer.destroy_after(400);
        self.link.reset();
        self.pending_claim = false;
        self.replaced = false;
        self.host_left = false;
        platform::release_screen();
        self.view = AppView::Home;
        self.role = Role::None;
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

    /// O dono decide na sala de espera se joga também ou só apresenta.
    pub fn set_host_card(&mut self, wants: bool) {
        if self.role != Role::Host || self.phase != GamePhase::Lobby || wants == self.my_card.is_some() {
            return;
        }
        self.my_card = wants.then(|| self.deal_for(&self.my_id));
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
        audio::play_mark_sound(self.muted, true);
        if self.role == Role::Player && self.host_protocol >= 3 && self.is_connected() {
            self.awaiting_card = true;
            if self.send_to_host(&ClientToHost::RequestCard) {
                render_now();
                return;
            }
            self.awaiting_card = false;
        }
        if self.role == Role::Host {
            self.my_card = Some(self.deal_for(&self.my_id));
            self.sync_host_self_record();
            self.rebuild_public_players();
            self.broadcast_state_sync();
            self.persist_host_session(true);
        } else {
            self.my_card = Some(BingoCard::generate());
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

        self.broadcast(&HostToClient::GameStarted {
            state: self.build_public_state(),
        });
        self.persist_host_session(true);
        self.play_opening();
        render_now();
    }

    /// "Vamos começar!" na tela de todo mundo, por cima de tudo, por alguns segundos.
    fn play_opening(&mut self) {
        self.opening_gen += 1;
        let gen = self.opening_gen;
        crate::ui::show_opening(self);
        audio::play_opening_sound(self.muted);
        schedule_timeout(crate::ui::OPENING_MS, move || {
            if with_app_ref(|app| app.opening_gen == gen).unwrap_or(false) {
                crate::ui::hide_opening();
            }
        });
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

        // O globo mistura por 1,2 a 2s e então solta a bola no trilho.
        let mix_ms = 1200 + (js_sys::Math::random() * 800.0).floor() as u32;
        let duration_ms = mix_ms + crate::scene::RAIL_MS;
        self.is_rolling = true;
        self.rail_ball = None;
        self.globe_stops_at = js_sys::Date::now() + mix_ms as f64 + crate::scene::COAST_SECS as f64 * 1000.0;
        self.roll_gen += 1;
        let gen = self.roll_gen;

        self.broadcast(&HostToClient::DrawRolling {
            duration_ms,
            number: Some(target_num),
        });

        audio::play_tick_sound(self.muted, 0.0);
        render_now();

        let now = js_sys::Date::now();
        schedule_rail(gen, now, duration_ms, target_num);
        schedule_roll_step(gen, now, duration_ms, Some(target_num));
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

        self.broadcast(&HostToClient::NumberDrawn {
            number: num,
            drawn_numbers: self.drawn_numbers.clone(),
        });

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

        self.broadcast(&HostToClient::RoundReset {
            state: self.build_public_state(),
        });
        self.deal_new_round();
        self.persist_host_session(true);
        render_now();
    }

    pub fn click_card_cell(&mut self, idx: usize) {
        if js_sys::Date::now() - self.last_swipe_ms < 250.0 {
            return;
        }
        if self.phase != GamePhase::Playing {
            return;
        }
        // Marcou: a cartela na mão passa a ser a definitiva.
        self.awaiting_card = false;
        let Some(card) = self.my_card.as_mut() else {
            return;
        };
        match card.toggle_cell(idx, &self.drawn_numbers) {
            Ok(marked) => {
                self.invalid_cell_idx = None;
                audio::play_mark_sound(self.muted, marked);
                if marked {
                    self.fresh_mark.set(Some(idx));
                }
                if self.role == Role::Host {
                    self.sync_host_self_record();
                    self.players_changed();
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

        // O botão só acende com a cartela fechada; isto cobre o BINGO! que ficou na fila
        // e volta a ser enviado quando a rodada já é outra.
        let Some(win) = card.check_win(&self.drawn_numbers, self.mode) else {
            return;
        };

        if self.role == Role::Host {
            self.approve_winner(
                self.my_id.clone(),
                self.my_name.trim().to_string(),
                win.pattern_label,
                win.winning_indices,
                card,
            );
            render_now();
        } else {
            let sent = self.is_connected()
                && self.send_to_host(&ClientToHost::ClaimBingo {
                    player_id: self.my_id.clone(),
                    player_name: self.my_name.trim().to_string(),
                    card,
                });
            if !sent {
                self.pending_claim = true;
                render_now();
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
        self.broadcast(&HostToClient::BingoApproved {
            state: self.build_public_state(),
        });
        self.persist_host_session(true);
        audio::play_bingo_fanfare(self.muted);
        audio::launch_confetti();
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
            client_id: self.client_id.clone(),
        };
        save_player_session(&session);
    }

    fn send_client_progress(&self) {
        if self.role != Role::Player {
            return;
        }
        if let Some(card) = self.my_card.as_ref() {
            self.send_to_host(&ClientToHost::UpdateProgress {
                player_id: self.my_id.clone(),
                marked_count: card.marked_count(),
                remaining_to_win: card.remaining_to_win(&self.drawn_numbers, self.mode),
                numbers: self.settled_numbers(),
            });
        }
    }

    fn settled_numbers(&self) -> Option<[u8; 25]> {
        self.my_card.as_ref().filter(|_| !self.awaiting_card).map(|c| c.numbers)
    }

    /// Cartela que menos empata com as que estão na sala, fora a de quem vai recebê-la.
    fn deal_for(&self, player_key: &str) -> BingoCard {
        let in_play: Vec<[u8; 25]> = self
            .host_players
            .values()
            .filter(|r| r.id != player_key)
            .filter_map(|r| r.numbers)
            .collect();
        deal_card(&in_play)
    }

    /// Alguém chegou com uma cartela guardada igual à de outra pessoa. Só na sala de espera:
    /// depois de começar, ninguém perde o que já marcou.
    fn has_repeated_card(&self, player_key: &str) -> bool {
        let Some(mine) = self.host_players.get(player_key).and_then(|r| r.numbers) else {
            return false;
        };
        self.phase == GamePhase::Lobby
            && self
                .host_players
                .values()
                .any(|r| r.id != player_key && r.numbers.is_some_and(|n| same_card(&n, &mine)))
    }

    fn send_card_to(&mut self, player_key: &str) {
        let numbers = self.deal_for(player_key).numbers;
        if let Some(rec) = self.host_players.get_mut(player_key) {
            rec.numbers = Some(numbers);
        }
        if let Ok(json) = serde_json::to_string(&HostToClient::DealCard { numbers }) {
            self.peer.send_to(player_key, &json);
        }
    }

    /// Rodada nova: todo mundo recebe outra cartela, numa ordem sorteada, porque em sala
    /// pequena quem recebe por último fica com os números mais repetidos.
    fn deal_new_round(&mut self) {
        let mut keys: Vec<String> = Vec::new();
        for rec in self.host_players.values_mut() {
            if rec.numbers.take().is_some() && (rec.is_host || rec.connected) {
                keys.push(rec.id.clone());
            }
        }
        shuffle(&mut keys);
        for key in keys {
            if key == self.my_id {
                self.my_card = Some(self.deal_for(&key));
                self.sync_host_self_record();
            } else {
                self.send_card_to(&key);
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

        if on_my_card && !self.card_visible() {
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
                numbers: self.my_card.as_ref().map(|c| c.numbers),
                connected: true,
                client_id: self.client_id.clone(),
                ping_ms: None,
                last_seen_ms: 0.0,
                heartbeat: false,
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
                ping_ms: r.ping_ms,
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
            protocol: PROTOCOL_VERSION,
        }
    }

    fn broadcast(&self, msg: &HostToClient) {
        if let Ok(json) = serde_json::to_string(msg) {
            self.peer.broadcast(&json);
        }
    }

    fn broadcast_state_sync(&self) {
        self.broadcast(&HostToClient::StateSync {
            state: self.build_public_state(),
        });
    }

    fn apply_public_state(&mut self, state: PublicRoomState) {
        self.room_code = state.room_code;
        self.host_name = state.host_name;
        self.phase = state.phase;
        self.mode = state.mode;
        self.host_protocol = state.protocol;
        if state.protocol < 3 {
            self.awaiting_card = false;
        }
        self.drawn_numbers = state.drawn_numbers;
        self.current_number = state.current_number;
        self.players = state.players;
        self.winner = state.winner;
        // Quem perdeu a troca de rodada volta com carimbos de números que não saíram nesta.
        let stale_marks = self
            .my_card
            .as_mut()
            .is_some_and(|card| card.retain_drawn(&self.drawn_numbers));
        if stale_marks {
            self.persist_player_session(true);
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
        let now = js_sys::Date::now();
        if let Some(rec) = app.host_players.get_mut(peer_key) {
            rec.last_seen_ms = now;
            if !rec.connected {
                rec.connected = true;
                app.players_changed();
            }
        }
        match msg {
            ClientToHost::Join {
                player_id: _,
                name,
                has_card,
                marked_count,
                remaining_to_win,
                client_id,
                numbers,
                wants_card,
            } => {
                app.host_players.remove(peer_key);
                let others: Vec<RosterEntry> = app
                    .host_players
                    .values()
                    .map(|r| RosterEntry {
                        key: r.id.clone(),
                        client_id: r.client_id.clone(),
                        name: r.name.clone(),
                        connected: r.connected,
                    })
                    .collect();
                let resolved = resolve_join(&others, &client_id, &name);
                if let Some(old_key) = resolved.replaces.as_deref() {
                    app.host_players.remove(old_key);
                    if resolved.kick_previous {
                        if let Ok(json) = serde_json::to_string(&HostToClient::Replaced) {
                            app.peer.dismiss_connection(old_key, &json);
                        }
                    } else {
                        app.peer.remove_connection(old_key);
                    }
                    // O id P2P muda a cada reconexão; o vencedor continua sendo a mesma pessoa.
                    if let Some(w) = app.winner.as_mut().filter(|w| w.player_id == old_key) {
                        w.player_id = peer_key.to_string();
                    }
                }
                app.host_players.insert(
                    peer_key.to_string(),
                    HostPlayerRecord {
                        id: peer_key.to_string(),
                        name: resolved.name.clone(),
                        is_host: false,
                        has_card,
                        marked_count,
                        remaining_to_win,
                        numbers: numbers.filter(|n| BingoCard::from_numbers(*n).is_some()),
                        connected: true,
                        client_id,
                        ping_ms: None,
                        last_seen_ms: now,
                        heartbeat: false,
                    },
                );
                app.rebuild_public_players();

                let welcome = HostToClient::Welcome {
                    state: app.build_public_state(),
                };
                if let Ok(json) = serde_json::to_string(&welcome) {
                    app.peer.send_to(peer_key, &json);
                }
                if wants_card || app.has_repeated_card(peer_key) {
                    app.send_card_to(peer_key);
                }
                app.players_changed();
            }
            ClientToHost::RequestCard => {
                let known = app.host_players.contains_key(peer_key);
                if known && app.phase == GamePhase::Lobby {
                    app.send_card_to(peer_key);
                }
            }
            ClientToHost::Ping { t, rtt_ms } => {
                if let Some(rec) = app.host_players.get_mut(peer_key) {
                    rec.heartbeat = true;
                    let newly_measured = rec.ping_ms.is_none() && rtt_ms.is_some();
                    rec.ping_ms = rtt_ms;
                    if newly_measured {
                        app.players_changed();
                    }
                }
                if let Ok(json) = serde_json::to_string(&HostToClient::Pong { t }) {
                    app.peer.send_to(peer_key, &json);
                }
            }
            ClientToHost::Leave => {
                app.peer.remove_connection(peer_key);
                app.host_players.remove(peer_key);
                app.players_changed();
            }
            ClientToHost::UpdateProgress {
                player_id: _,
                marked_count,
                remaining_to_win,
                numbers,
            } => {
                if let Some(rec) = app.host_players.get_mut(peer_key) {
                    if let Some(card) = numbers.and_then(BingoCard::from_numbers) {
                        rec.numbers = Some(card.numbers);
                    }
                    rec.marked_count = marked_count;
                    rec.remaining_to_win = remaining_to_win;
                }
                if app.has_repeated_card(peer_key) {
                    app.send_card_to(peer_key);
                }
                app.players_changed();
            }
            ClientToHost::ClaimBingo {
                player_id: _,
                player_name,
                card,
            } => {
                if app.phase != GamePhase::Playing {
                    return;
                }
                // O nome da lista já vem desambiguado quando há dois iguais.
                let player_name = app
                    .host_players
                    .get(peer_key)
                    .map(|r| r.name.clone())
                    .unwrap_or(player_name);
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
                        // Quem errou estava com a rodada desatualizada: o estado certo apaga o botão.
                        let sync = HostToClient::StateSync {
                            state: app.build_public_state(),
                        };
                        if let Ok(json) = serde_json::to_string(&sync) {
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
    // Chega a cada poucos segundos: atualiza só o indicador, sem redesenhar a tela.
    if let HostToClient::Pong { t } = msg {
        with_app(|app| {
            let now = js_sys::Date::now();
            app.link.received(now);
            app.link.pong(t, now);
            crate::ui::refresh_connection_indicator(app);
        });
        return;
    }
    with_app(|app| {
        if app.role != Role::Player {
            return;
        }
        app.link.received(js_sys::Date::now());
        match msg {
            HostToClient::Welcome { state } => app.on_welcome(state),
            HostToClient::StateSync { state } => {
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
                // Começou antes de a troca chegar ao dono: vale a cartela que está na mão.
                app.awaiting_card = false;
                app.persist_player_session(true);
                app.play_opening();
            }
            HostToClient::DrawRolling { duration_ms, number } => {
                crate::ui::hide_opening();
                app.is_rolling = true;
                app.rail_ball = None;
                // Sem a bola no aviso (sala de versão antiga), o giro dura até o anúncio.
                let spin_ms = match number {
                    Some(_) => {
                        duration_ms.saturating_sub(crate::scene::RAIL_MS) as f64
                            + crate::scene::COAST_SECS as f64 * 1000.0
                    }
                    None => duration_ms as f64,
                };
                app.globe_stops_at = js_sys::Date::now() + spin_ms;
                app.roll_gen += 1;
                let gen = app.roll_gen;
                audio::play_tick_sound(app.muted, 0.0);
                let now = js_sys::Date::now();
                if let Some(num) = number.filter(|n| (1..=75).contains(n)) {
                    schedule_rail(gen, now, duration_ms, num);
                }
                schedule_roll_step(gen, now, duration_ms, None);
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
                app.awaiting_card = app.host_protocol >= 3;
                app.persist_player_session(true);
                app.send_client_progress();
            }
            HostToClient::DealCard { numbers } => {
                if app.awaiting_card || app.phase == GamePhase::Lobby {
                    if let Some(card) = BingoCard::from_numbers(numbers) {
                        app.my_card = Some(card);
                    }
                }
                app.awaiting_card = false;
                app.persist_player_session(true);
                app.send_client_progress();
            }
            HostToClient::BingoApproved { state } => {
                app.apply_public_state(state);
                app.roll_gen += 1;
                app.is_rolling = false;
                audio::play_bingo_fanfare(app.muted);
                audio::launch_confetti();
            }
            // O estado que o dono manda em seguida já apaga o botão.
            HostToClient::BingoRejected { .. } => {}
            HostToClient::Error { message } => {
                app.push_toast("error", "Aviso da sala", message);
            }
            HostToClient::Pong { .. } => {} // tratado acima
            HostToClient::Replaced => {
                app.replaced = true;
                app.stop_rolling();
            }
            HostToClient::HostLeft => {
                app.host_left = true;
                app.stop_rolling();
            }
        }
    });
    render_now();
}

fn schedule_net_tick(gen: u64, delay_ms: i32) {
    schedule_timeout(delay_ms, move || {
        let keep = with_app(|app| {
            if app.net_gen != gen {
                return false;
            }
            app.peer.reap();
            app.net_tick();
            app.net_gen == gen
        })
        .unwrap_or(true);
        if keep {
            schedule_net_tick(gen, 1_000);
        }
    });
}

/// Solta a bola no trilho a tempo de ela chegar ao copo junto com o anúncio.
fn schedule_rail(gen: u64, started_ms: f64, total_ms: u32, num: u8) {
    let mix_ms = total_ms.saturating_sub(crate::scene::RAIL_MS);
    schedule_timeout(mix_ms as i32, move || {
        with_app(|app| {
            if app.roll_gen == gen && app.is_rolling {
                // O instante previsto, e não o de agora: o timer pode ter atrasado.
                app.rail_ball = Some((num, started_ms + mix_ms as f64));
                render_now();
            }
        });
    });
}

/// Ritmo de "giro do globo". Usa o relógio de verdade: em aba de fundo os timers são
/// espaçados pelo navegador e contar passos fazia o sorteio demorar mais de 10s.
fn schedule_roll_step(gen: u64, started_ms: f64, total_ms: u32, target_num: Option<u8>) {
    let elapsed = (js_sys::Date::now() - started_ms).max(0.0);
    let remaining = total_ms as f64 - elapsed;
    let progress = (elapsed / total_ms.max(1) as f64).clamp(0.0, 1.0) as f32;
    // Desacelera de 85ms para 175ms, como bolas assentando na gaiola.
    let mut step_ms = (85.0 + progress * progress * 90.0) as f64;
    if target_num.is_some() {
        step_ms = step_ms.min(remaining.max(0.0));
    }

    schedule_timeout(step_ms.ceil() as i32, move || {
        let elapsed = js_sys::Date::now() - started_ms;
        let keep = with_app(|app| {
            if app.roll_gen != gen || app.phase != GamePhase::Playing || !app.is_rolling {
                return false;
            }
            match target_num {
                Some(num) if elapsed >= total_ms as f64 => {
                    app.finish_host_draw(num);
                    return false;
                }
                // O número sorteado não chegou: não deixa o jogador girando para sempre.
                None if elapsed > total_ms as f64 + 5_000.0 => {
                    app.stop_rolling();
                    render_now();
                    return false;
                }
                _ => {}
            }
            match app.rail_ball {
                Some(_) => audio::play_rail_sound(app.muted, progress),
                None => audio::play_tick_sound(app.muted, progress),
            }
            true
        })
        .unwrap_or(false);
        if keep {
            schedule_roll_step(gen, started_ms, total_ms, target_num);
        }
    });
}

fn schedule_auto_draw(secs: u32, gen: u64) {
    // O intervalo é entre bolas soltas; a viagem pelo trilho já faz parte dele.
    let wait_ms = (secs * 1000).saturating_sub(crate::scene::RAIL_MS);
    schedule_timeout(wait_ms as i32, move || {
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

/// Deixa `#CODIGO` no endereço de quem está na sala (ou limpa), sem criar histórico.
fn show_room_in_url(room_code: Option<&str>) {
    let url = share_url_for_room(room_code.unwrap_or_default());
    let url = url.trim_end_matches('#');
    if let Some(window) = web_sys::window() {
        if window.location().href().is_ok_and(|now| now == url) {
            return;
        }
        if let Ok(history) = window.history() {
            let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(url));
        }
    }
}

pub fn share_url_for_room(room_code: &str) -> String {
    let Some(window) = web_sys::window() else {
        return format!("#{}", room_code);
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
    format!("{}{}#{}", origin, pathname, room_code)
}

impl App {
    pub fn copy_to_clipboard(&self, text: String, title: &'static str, body: String) {
        let shown = text.clone();
        platform::copy_text(&text, move |ok| {
            with_app(|app| {
                if ok {
                    app.push_toast("success", title, body);
                } else {
                    app.push_toast("info", "Copie manualmente", shown);
                }
            });
        });
    }

    /// Folha de compartilhamento do celular quando existe; senão copia o link.
    pub fn share_invite(&self) {
        let link = share_url_for_room(&self.room_code);
        if platform::can_share() {
            platform::share_link(
                "Bingo ao Vivo",
                &format!("Entre na minha sala de bingo! Código: {}", self.room_code),
                &link,
            );
        } else {
            self.copy_to_clipboard(
                link,
                "Link copiado!",
                "Envie o link para quem for jogar.".to_string(),
            );
        }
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
