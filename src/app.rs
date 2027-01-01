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
    pub show_caller_board: bool,
    pub auto_draw_secs: u32, // 0 = manual, 5 or 8 = auto
    pub auto_draw_gen: u64,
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

    let app = Rc::new(RefCell::new(App {
        view: AppView::Home,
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
        show_caller_board: false,
        auto_draw_secs: 0,
        auto_draw_gen: 0,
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
        self.room_code = clean_code.clone();
        self.drawn_numbers.clear();
        self.current_number = None;
        self.winner = None;
        self.last_draw_alert = None;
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
                self.push_toast("info", "Cartela removida", "Você está apenas apresentando o sorteio.");
            } else {
                self.push_toast("warning", "Partida em andamento", "Você já está jogando nesta rodada.");
            }
        } else {
            self.my_card = Some(BingoCard::generate());
            self.push_toast(
                "success",
                "Cartela garantida!",
                "Agora você também joga enquanto sorteia os números.",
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
        if self.role != Role::Host || self.phase != GamePhase::Playing {
            return;
        }
        let Some(num) = draw_next_number(&self.drawn_numbers) else {
            self.push_toast("info", "Fim dos números", "Todas as 75 bolas já foram sorteadas!");
            self.auto_draw_secs = 0;
            self.auto_draw_gen += 1;
            render_now();
            return;
        };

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
    }

    pub fn set_auto_draw(&mut self, secs: u32) {
        if self.role != Role::Host {
            return;
        }
        self.auto_draw_secs = secs;
        self.auto_draw_gen += 1;
        let gen = self.auto_draw_gen;
        if secs > 0 && self.phase == GamePhase::Playing {
            schedule_auto_draw(secs, gen);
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
                app.push_toast(
                    "success",
                    "O jogo começou!",
                    format!("Modo: {}. Fique atento aos números sorteados!", app.mode.label()),
                );
            }
            HostToClient::NumberDrawn {
                number,
                drawn_numbers,
            } => {
                app.drawn_numbers = drawn_numbers;
                app.current_number = Some(number);
                app.on_number_drawn_feedback(number);
            }
            HostToClient::RoundReset { state } => {
                app.apply_public_state(state);
                app.last_draw_alert = None;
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

fn schedule_auto_draw(secs: u32, gen: u64) {
    schedule_timeout((secs * 1000) as i32, move || {
        let should_continue = with_app(|app| {
            if app.role == Role::Host
                && app.phase == GamePhase::Playing
                && app.auto_draw_secs == secs
                && app.auto_draw_gen == gen
            {
                app.draw_number();
                app.auto_draw_secs > 0
                    && app.phase == GamePhase::Playing
                    && app.auto_draw_gen == gen
            } else {
                false
            }
        })
        .unwrap_or(false);
        if should_continue {
            schedule_auto_draw(secs, gen);
        }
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
