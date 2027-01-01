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

#[derive(Debug, Clone)]
pub struct DrawAlert {
    pub number: u8,
    pub letter: char,
    pub on_my_card: bool,
    pub has_card: bool,
    pub seq: u64,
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

    // UI & UX state
    pub connecting: bool,
    pub connected_to_host: bool,
    pub home_error: Option<String>,
    pub muted: bool,
    pub auto_draw_secs: u32, // 0 = manual, 5 or 8 = auto
    pub auto_draw_gen: u64,
    pub is_rolling: bool,
    pub rolling_preview_num: Option<u8>,
    pub roll_gen: u64,
    pub unseen_card_hit: bool,
    pub last_draw_alert: Option<DrawAlert>,
    pub invalid_cell_idx: Option<usize>,
    pub toasts: Vec<ToastMessage>,
    pub next_toast_id: u64,

    pub peer: PeerBridge,
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = RefCell::new(None);
    static RENDER_QUEUED: std::cell::Cell<bool> = std::cell::Cell::new(false);
}

pub fn init_app() -> Rc<RefCell<App>> {
    let saved_name = load_saved_name().unwrap_or_default();
    let url_room = load_room_from_url().unwrap_or_default();
    let initial_home_tab = if url_room.is_empty() {
        HomeTab::Create
    } else {
        HomeTab::Join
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
        connecting: false,
        connected_to_host: false,
        home_error: None,
        muted: false,
        auto_draw_secs: 0,
        auto_draw_gen: 0,
        is_rolling: false,
        rolling_preview_num: None,
        roll_gen: 0,
        unseen_card_hit: false,
        last_draw_alert: None,
        invalid_cell_idx: None,
        toasts: Vec::new(),
        next_toast_id: 1,
        peer: PeerBridge::new(),
    }));

    APP.with(|cell| {
        *cell.borrow_mut() = Some(app.clone());
    });
    app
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

    pub fn create_room(&mut self) {
        let name = self.my_name.trim().to_string();
        if name.is_empty() {
            self.home_error = Some("Digite seu nome para criar a sala.".to_string());
            render_now();
            return;
        }
        save_name(&name);
        self.home_error = None;
        self.connecting = true;
        self.role = Role::Host;
        self.room_tab = RoomTab::Draw;

        let code = generate_room_code();
        let peer_id = room_code_to_peer_id(&code);
        self.room_code = code.clone();
        self.host_name = name.clone();
        self.mode = self.create_mode;
        self.phase = GamePhase::Lobby;
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.auto_draw_secs = 0;
        self.auto_draw_gen += 1;
        self.is_rolling = false;
        self.rolling_preview_num = None;
        self.roll_gen += 1;
        self.unseen_card_hit = false;
        self.host_players.clear();

        if self.host_wants_card_on_create {
            self.my_card = Some(BingoCard::generate());
        } else {
            self.my_card = None;
        }

        render_now();

        let res = self.peer.start_peer(
            Some(&peer_id),
            move |assigned_id| {
                with_app(|app| {
                    app.my_id = assigned_id;
                    app.connecting = false;
                    app.connected_to_host = true;
                    app.view = AppView::Room;
                    app.sync_host_self_record();
                    app.rebuild_public_players();
                    app.push_toast(
                        "success",
                        "Sala criada!",
                        format!("Compartilhe o código {} com os jogadores.", app.room_code),
                    );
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
                            });
                            render_now();
                        },
                    );
                });
            },
            move |err_type, err_msg| {
                with_app(|app| {
                    app.connecting = false;
                    if err_type == "unavailable-id" {
                        app.home_error = Some("Código em uso, tente criar novamente.".to_string());
                        app.peer.destroy();
                        app.view = AppView::Home;
                        app.role = Role::None;
                    } else {
                        app.home_error = Some(format!("Erro de rede: {}", err_msg));
                        app.push_toast("error", "Erro na conexão", err_msg);
                    }
                });
                render_now();
            },
        );

        if let Err(e) = res {
            self.connecting = false;
            self.role = Role::None;
            self.home_error = Some(e);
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
        self.home_error = None;
        self.connecting = true;
        self.connected_to_host = false;
        self.role = Role::Player;
        self.room_tab = RoomTab::Card;
        self.room_code = clean_code.clone();
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
        self.is_rolling = false;
        self.rolling_preview_num = None;
        self.roll_gen += 1;
        self.unseen_card_hit = false;
        self.my_card = Some(BingoCard::generate());
        render_now();

        let target_host_peer = room_code_to_peer_id(&clean_code);

        let res = self.peer.start_peer(
            None,
            move |assigned_id| {
                let host_peer_id = target_host_peer.clone();
                let mut connect_err = None;
                with_app(|app| {
                    app.my_id = assigned_id;
                    match app.peer.connect_to(&host_peer_id) {
                        Ok(conn) => {
                            app.peer.attach_connection_handlers(
                                "host".to_string(),
                                conn,
                                |_| {
                                    with_app(|app| {
                                        app.connected_to_host = true;
                                        app.connecting = false;
                                        app.view = AppView::Room;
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
                                    });
                                    render_now();
                                },
                                |_, raw| {
                                    handle_client_incoming_message(&raw);
                                },
                                |_| {
                                    with_app(|app| {
                                        app.connected_to_host = false;
                                        app.push_toast(
                                            "warning",
                                            "Conexão encerrada",
                                            "O dono da sala desconectou ou a sala foi fechada.",
                                        );
                                    });
                                    render_now();
                                },
                            );
                        }
                        Err(e) => {
                            connect_err = Some(e);
                        }
                    }
                });
                if let Some(e) = connect_err {
                    with_app(|app| {
                        app.connecting = false;
                        app.home_error = Some(e);
                        app.peer.destroy();
                        app.role = Role::None;
                    });
                    render_now();
                }
            },
            |_| {},
            move |err_type, err_msg| {
                with_app(|app| {
                    app.connecting = false;
                    let friendly = if err_type == "peer-unavailable" {
                        format!("Sala {} não encontrada. Confira o código com o dono do jogo.", app.room_code)
                    } else {
                        format!("Erro ao conectar: {}", err_msg)
                    };
                    if app.view == AppView::Home {
                        app.home_error = Some(friendly);
                        app.peer.destroy();
                        app.role = Role::None;
                    } else {
                        app.push_toast("error", "Erro de conexão", friendly);
                    }
                });
                render_now();
            },
        );

        if let Err(e) = res {
            self.connecting = false;
            self.role = Role::None;
            self.home_error = Some(e);
            render_now();
        }
    }

    pub fn leave_room(&mut self) {
        self.auto_draw_gen += 1;
        self.auto_draw_secs = 0;
        self.roll_gen += 1;
        self.is_rolling = false;
        self.rolling_preview_num = None;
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
                "Acesse a aba Minha Cartela para acompanhar e marcar.",
            );
        }
        self.sync_host_self_record();
        self.rebuild_public_players();
        self.broadcast_state_sync();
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
        } else {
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
        self.rolling_preview_num = None;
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
        self.push_toast("success", "Partida iniciada!", "Sorteie o primeiro número para começar.");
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
        let preview = pick_random_undrawn_preview(&self.drawn_numbers, None);
        self.rolling_preview_num = preview;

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
        self.rolling_preview_num = None;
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
        self.rolling_preview_num = None;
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
        let clicked_num = card.numbers.get(idx).copied().unwrap_or(0);
        match card.toggle_cell(idx, &self.drawn_numbers) {
            Ok(marked) => {
                self.invalid_cell_idx = None;
                audio::play_mark_sound(self.muted, marked);
                if self.role == Role::Host {
                    self.sync_host_self_record();
                    self.rebuild_public_players();
                    self.broadcast_state_sync();
                } else {
                    self.send_client_progress();
                }
                render_now();
            }
            Err(_) => {
                audio::play_invalid_sound(self.muted);
                self.invalid_cell_idx = Some(idx);
                self.push_toast(
                    "warning",
                    "Ainda não foi sorteado!",
                    format!("O número {} ainda não saiu no globo.", clicked_num),
                );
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
        self.rolling_preview_num = None;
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
        audio::play_bingo_fanfare(self.muted);
        audio::launch_confetti();
        self.push_toast(
            "success",
            "BINGO!",
            format!("{} venceu com {}!", player_name, pattern_label),
        );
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

        let body = if !has_card {
            format!("Número {}-{} sorteado!", letter, num)
        } else if on_my_card {
            format!("Você tem {}-{} na sua cartela! Clique para marcar.", letter, num)
        } else {
            format!("Saiu {}-{}. Esse número não está na sua cartela.", letter, num)
        };

        self.push_toast(
            if on_my_card { "success" } else { "info" },
            format!("Bola sorteada: {} - {:02}", letter, num),
            body.clone(),
        );

        if is_document_hidden() {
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
                app.push_toast("info", "Novo jogador", format!("{} entrou na sala!", clean_name));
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
            }
            HostToClient::GameStarted { state } => {
                app.apply_public_state(state);
                app.last_draw_alert = None;
                app.is_rolling = false;
                app.rolling_preview_num = None;
                app.roll_gen += 1;
                app.unseen_card_hit = false;
                app.room_tab = RoomTab::Card;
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
                app.rolling_preview_num =
                    pick_random_undrawn_preview(&app.drawn_numbers, app.rolling_preview_num);
                audio::play_tick_sound(app.muted, 0.0);
                schedule_roll_step(gen, 0, duration_ms, None);
            }
            HostToClient::NumberDrawn {
                number,
                drawn_numbers,
            } => {
                app.roll_gen += 1;
                app.is_rolling = false;
                app.rolling_preview_num = None;
                app.drawn_numbers = drawn_numbers;
                app.current_number = Some(number);
                app.on_number_drawn_feedback(number);
            }
            HostToClient::RoundReset { state } => {
                app.apply_public_state(state);
                app.last_draw_alert = None;
                app.roll_gen += 1;
                app.is_rolling = false;
                app.rolling_preview_num = None;
                app.unseen_card_hit = false;
                app.my_card = Some(BingoCard::generate());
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
                app.rolling_preview_num = None;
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

fn pick_random_undrawn_preview(drawn: &[u8], prev: Option<u8>) -> Option<u8> {
    let mut pool: Vec<u8> = (1u8..=75)
        .filter(|n| !drawn.contains(n) && Some(*n) != prev)
        .collect();
    if pool.is_empty() {
        return draw_next_number(drawn);
    }
    let idx = ((js_sys::Math::random() * (pool.len() as f64)).floor() as usize).min(pool.len() - 1);
    Some(pool.swap_remove(idx))
}

fn schedule_roll_step(gen: u64, elapsed_ms: u32, total_ms: u32, target_num: Option<u8>) {
    let progress = (elapsed_ms as f32 / total_ms.max(1) as f32).clamp(0.0, 1.0);
    // Decelerate from 75ms to 165ms for dramatic suspense near the end
    let step_ms = (75.0 + progress * progress * 95.0).round() as u32;
    let next_elapsed = elapsed_ms + step_ms;

    schedule_timeout(step_ms as i32, move || {
        enum Action {
            Continue(Option<u8>),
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
                // Client waits for authoritative NumberDrawn, just keep ticking gently if needed
            }
            let preview = pick_random_undrawn_preview(&app.drawn_numbers, app.rolling_preview_num);
            app.rolling_preview_num = preview;
            audio::play_tick_sound(app.muted, progress);
            Action::Continue(preview)
        })
        .unwrap_or(Action::Stop);

        match action {
            Action::Continue(preview) => {
                if let Some(n) = preview {
                    crate::ui::patch_rolling_balls(n);
                }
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

fn load_room_from_url() -> Option<String> {
    let window = web_sys::window()?;
    let search = window.location().search().ok()?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
    params
        .get("sala")
        .or_else(|| params.get("room"))
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty())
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

pub fn share_url_for_room(room_code: &str) -> String {
    let Some(window) = web_sys::window() else {
        return format!("?sala={}", room_code);
    };
    let loc = window.location();
    let origin = loc.origin().unwrap_or_default();
    let pathname = loc.pathname().unwrap_or_else(|_| "/".to_string());
    format!("{}{}?sala={}", origin, pathname, room_code)
}

pub fn copy_text_to_clipboard(text: &str) {
    if let Some(window) = web_sys::window() {
        let clipboard = window.navigator().clipboard();
        let _ = clipboard.write_text(text);
    }
}
