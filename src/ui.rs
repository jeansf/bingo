use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Document, Element, Event, HtmlElement, HtmlInputElement, HtmlSelectElement};

use crate::app::{
    copy_text_to_clipboard, render_now, share_url_for_room, with_app, with_app_ref, App, AppView,
    Role,
};
use crate::audio;
use crate::bingo::{letter_color_class, letter_for, BingoCard, BingoMode, GamePhase};

thread_local! {
    static UI_CLOSURES: RefCell<Vec<Closure<dyn FnMut(Event)>>> = RefCell::new(Vec::new());
}

fn clear_closures() {
    UI_CLOSURES.with(|c| c.borrow_mut().clear());
}

fn add_listener<F>(doc: &Document, id: &str, event_name: &str, mut handler: F)
where
    F: FnMut(Event) + 'static,
{
    let Some(el) = doc.get_element_by_id(id) else {
        return;
    };
    let closure = Closure::wrap(Box::new(move |e: Event| {
        handler(e);
    }) as Box<dyn FnMut(Event)>);
    let _ = el.add_event_listener_with_callback(event_name, closure.as_ref().unchecked_ref());
    UI_CLOSURES.with(|c| c.borrow_mut().push(closure));
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn render() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(doc) = window.document() else {
        return;
    };
    let Some(root) = doc.get_element_by_id("app-root") else {
        return;
    };

    clear_closures();

    let (html, view, phase, has_card) = with_app_ref(|app| {
        let html = match app.view {
            AppView::Home => build_home_html(app),
            AppView::Room => build_room_html(app),
        };
        (html, app.view, app.phase, app.my_card.is_some())
    })
    .unwrap_or_default();

    root.set_inner_html(&html);

    match view {
        AppView::Home => bind_home_events(&doc),
        AppView::Room => bind_room_events(&doc, phase, has_card),
    }

    with_app_ref(|app| {
        render_toasts(app);
    });
}

pub fn render_toasts(app: &App) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(layer) = doc.get_element_by_id("toast-layer") else {
        return;
    };
    let mut html = String::new();
    for toast in &app.toasts {
        html.push_str(&format!(
            r#"<div class="toast toast-{kind}" role="status">
                <div class="toast-dot"></div>
                <div class="toast-content">
                    <div class="toast-title">{title}</div>
                    <div class="toast-body">{body}</div>
                </div>
            </div>"#,
            kind = toast.kind,
            title = escape_html(&toast.title),
            body = escape_html(&toast.body),
        ));
    }
    layer.set_inner_html(&html);
}

fn build_home_html(app: &App) -> String {
    let name_esc = escape_html(&app.my_name);
    let code_esc = escape_html(&app.join_code_input);
    let has_invite = !app.join_code_input.trim().is_empty();

    let invite_banner = if has_invite {
        format!(
            r#"<div class="invite-banner">
                <span>Convite detectado para a sala <strong>{}</strong>. Digite seu nome e clique em <strong>Entrar na Sala</strong>.</span>
            </div>"#,
            code_esc
        )
    } else {
        String::new()
    };

    let error_banner = match app.home_error.as_ref() {
        Some(err) => format!(
            r#"<div class="error-banner" role="alert">{}</div>"#,
            escape_html(err)
        ),
        None => String::new(),
    };

    let connecting_label_create = if app.connecting && app.role == Role::Host {
        "Criando sala..."
    } else {
        "Criar Sala"
    };
    let connecting_label_join = if app.connecting && app.role == Role::Player {
        "Conectando..."
    } else {
        "Entrar na Sala"
    };
    let disabled_attr = if app.connecting { "disabled" } else { "" };
    let checked_attr = if app.host_wants_card_on_create {
        "checked"
    } else {
        ""
    };
    let sel_line = if app.create_mode == BingoMode::LineOrDiagonal {
        "selected"
    } else {
        ""
    };
    let sel_full = if app.create_mode == BingoMode::FullCard {
        "selected"
    } else {
        ""
    };

    format!(
        r#"<div class="page-shell home-shell">
            <header class="hero-header">
                <div class="brand-lockup">
                    <div class="brand-balls" aria-hidden="true">
                        <span class="mini-ball ball-b">B</span>
                        <span class="mini-ball ball-i">I</span>
                        <span class="mini-ball ball-n">N</span>
                        <span class="mini-ball ball-g">G</span>
                        <span class="mini-ball ball-o">O</span>
                    </div>
                    <h1>Bingo ao Vivo</h1>
                </div>
                <p class="hero-subtitle">
                    Salas multiplayer em tempo real direto no navegador — 100% WebAssembly &amp; PeerJS.
                    Crie uma sala, sorteie os números e jogue com amigos.
                </p>
            </header>

            {invite_banner}
            {error_banner}

            <main class="home-grid">
                <section class="panel-card host-entry-card" aria-labelledby="create-title">
                    <div class="panel-head">
                        <span class="role-tag role-tag-host">Dono do Jogo</span>
                        <h2 id="create-title">Criar Nova Sala</h2>
                        <p>Você comanda o globo de sorteio e pode pegar uma cartela para jogar junto.</p>
                    </div>

                    <div class="form-stack">
                        <label class="field-group" for="input-create-name">
                            <span>Seu nome</span>
                            <input id="input-create-name" type="text" maxlength="24" placeholder="Ex: Ana Paula" value="{name_esc}" autocomplete="name" />
                        </label>

                        <label class="field-group" for="select-create-mode">
                            <span>Regra para bater Bingo</span>
                            <select id="select-create-mode">
                                <option value="line" {sel_line}>Linha, Coluna ou Diagonal</option>
                                <option value="full" {sel_full}>Cartela Cheia</option>
                            </select>
                        </label>

                        <label class="checkbox-row" for="chk-host-card">
                            <input id="chk-host-card" type="checkbox" {checked_attr} />
                            <span>Também quero pegar uma cartela para jogar</span>
                        </label>

                        <button id="btn-create-room" class="btn btn-primary btn-lg" {disabled_attr}>
                            {connecting_label_create}
                        </button>
                    </div>
                </section>

                <section class="panel-card player-entry-card {join_highlight}" aria-labelledby="join-title">
                    <div class="panel-head">
                        <span class="role-tag role-tag-player">Jogador</span>
                        <h2 id="join-title">Entrar em uma Sala</h2>
                        <p>Receba alertas dos números sorteados em tempo real e marque sua cartela.</p>
                    </div>

                    <div class="form-stack">
                        <label class="field-group" for="input-join-name">
                            <span>Seu nome</span>
                            <input id="input-join-name" type="text" maxlength="24" placeholder="Ex: Carlos" value="{name_esc}" autocomplete="name" />
                        </label>

                        <label class="field-group" for="input-room-code">
                            <span>Código da sala</span>
                            <input id="input-room-code" class="code-input" type="text" maxlength="10" placeholder="EX: 7K9M2P" value="{code_esc}" autocomplete="off" />
                        </label>

                        <button id="btn-join-room" class="btn btn-accent btn-lg" {disabled_attr}>
                            {connecting_label_join}
                        </button>
                    </div>
                </section>
            </main>

            <footer class="home-footer">
                <span>Motor lógico, validação e áudio executando em Rust WebAssembly</span>
                <span>•</span>
                <span>Conexão P2P WebRTC via PeerJS</span>
            </footer>
        </div>"#,
        join_highlight = if has_invite { "card-highlighted" } else { "" }
    )
}

fn build_room_html(app: &App) -> String {
    let is_host = app.role == Role::Host;
    let role_badge = if is_host {
        r#"<span class="role-tag role-tag-host">Dono da Sala</span>"#
    } else {
        r#"<span class="role-tag role-tag-player">Jogador</span>"#
    };

    let conn_status = if app.connected_to_host {
        r#"<span class="status-pill status-online"><span class="status-dot"></span>Conectado</span>"#
    } else {
        r#"<span class="status-pill status-offline"><span class="status-dot"></span>Reconectando</span>"#
    };

    let mute_label = if app.muted { "Som: Mudo" } else { "Som: Ativo" };
    let notif_btn = if !audio::is_notification_granted() {
        r#"<button id="btn-enable-notif" class="btn btn-ghost btn-sm" title="Receber aviso mesmo em outra aba">Ativar Alertas</button>"#
    } else {
        ""
    };

    let draw_banner = build_draw_alert_banner(app);

    let main_content = match app.phase {
        GamePhase::Lobby => build_lobby_html(app),
        GamePhase::Playing => build_playing_html(app),
        GamePhase::Finished => build_finished_html(app),
    };

    format!(
        r#"<div class="page-shell room-shell">
            <header class="room-topbar">
                <div class="topbar-left">
                    <div class="room-code-box">
                        <span class="room-code-label">SALA</span>
                        <strong class="room-code-value" id="display-room-code">{code}</strong>
                    </div>
                    <button id="btn-copy-link" class="btn btn-soft btn-sm">Copiar Link</button>
                    <button id="btn-copy-code" class="btn btn-ghost btn-sm">Copiar Código</button>
                    {role_badge}
                    {conn_status}
                </div>

                <div class="topbar-right">
                    <span class="mode-chip">{mode}</span>
                    {notif_btn}
                    <button id="btn-toggle-mute" class="btn btn-ghost btn-sm">{mute_label}</button>
                    <button id="btn-leave-room" class="btn btn-danger-soft btn-sm">Sair</button>
                </div>
            </header>

            {draw_banner}

            {main_content}
        </div>"#,
        code = escape_html(&app.room_code),
        mode = app.mode.short_label(),
    )
}

fn build_draw_alert_banner(app: &App) -> String {
    if app.phase != GamePhase::Playing {
        return String::new();
    }
    let Some(alert) = app.last_draw_alert.as_ref() else {
        return String::new();
    };

    let (status_class, msg) = if !alert.has_card {
        (
            "draw-alert-neutral",
            format!(
                "Bola <strong>{}-{:02}</strong> sorteada e enviada aos jogadores.",
                alert.letter, alert.number
            ),
        )
    } else if alert.on_my_card {
        (
            "draw-alert-hit",
            format!(
                "Você tem <strong>{}-{:02}</strong> na sua cartela! Clique no número para marcar.",
                alert.letter, alert.number
            ),
        )
    } else {
        (
            "draw-alert-miss",
            format!(
                "Número <strong>{}-{:02}</strong> sorteado — não está na sua cartela.",
                alert.letter, alert.number
            ),
        )
    };

    let ball_cls = letter_color_class(alert.letter);

    format!(
        r#"<div id="draw-notification" class="draw-alert {status_class}" data-seq="{seq}" role="region" aria-live="polite">
            <div class="draw-alert-ball {ball_cls}">
                <span class="ball-letter">{letter}</span>
                <span class="ball-num">{num:02}</span>
            </div>
            <div class="draw-alert-copy">
                <div class="draw-alert-kicker">Novo número sorteado</div>
                <div class="draw-alert-text">{msg}</div>
            </div>
        </div>"#,
        seq = alert.seq,
        letter = alert.letter,
        num = alert.number,
    )
}

fn build_lobby_html(app: &App) -> String {
    let is_host = app.role == Role::Host;

    let host_controls = if is_host {
        let sel_line = if app.mode == BingoMode::LineOrDiagonal {
            "selected"
        } else {
            ""
        };
        let sel_full = if app.mode == BingoMode::FullCard {
            "selected"
        } else {
            ""
        };
        let toggle_card_label = if app.my_card.is_some() {
            "Remover Minha Cartela (Só Sortear)"
        } else {
            "Pegar Cartela para Jogar"
        };

        format!(
            r#"<section class="panel-card lobby-control-card">
                <h2>Preparar Partida</h2>
                <p class="muted-text">Compartilhe o código <strong>{code}</strong> ou envie o link para seus amigos entrarem.</p>

                <div class="lobby-actions-grid">
                    <label class="field-group" for="select-lobby-mode">
                        <span>Regra da rodada</span>
                        <select id="select-lobby-mode">
                            <option value="line" {sel_line}>Linha, Coluna ou Diagonal</option>
                            <option value="full" {sel_full}>Cartela Cheia</option>
                        </select>
                    </label>

                    <div class="lobby-btn-row">
                        <button id="btn-start-game" class="btn btn-primary btn-lg">Iniciar Partida</button>
                        <button id="btn-toggle-host-card" class="btn btn-soft">{toggle_card_label}</button>
                    </div>
                </div>
            </section>"#,
            code = escape_html(&app.room_code),
        )
    } else {
        format!(
            r#"<section class="panel-card lobby-control-card">
                <h2>Aguardando início</h2>
                <p class="muted-text">
                    <strong>{host}</strong> está preparando a sala. Assim que iniciar, os números sorteados aparecerão aqui com notificação.
                </p>
                <div class="rule-callout">
                    Regra escolhida: <strong>{rule}</strong>
                </div>
            </section>"#,
            host = escape_html(&app.host_name),
            rule = app.mode.label(),
        )
    };

    let card_section = match app.my_card.as_ref() {
        Some(card) => build_card_panel(card, &app.drawn_numbers, app.mode, GamePhase::Lobby, None, None),
        None => r#"<section class="panel-card spectator-card">
            <h3>Modo Apresentador</h3>
            <p class="muted-text">Você está comandando o sorteio sem cartela. Se quiser participar também, clique em <strong>Pegar Cartela para Jogar</strong>.</p>
        </section>"#
            .to_string(),
    };

    let players_section = build_players_panel(&app.players, &app.my_id, app.phase);

    format!(
        r#"<div class="room-lobby-layout">
            <div class="lobby-main-col">
                {host_controls}
                {card_section}
            </div>
            <aside class="lobby-side-col">
                {players_section}
            </aside>
        </div>"#
    )
}

fn build_playing_html(app: &App) -> String {
    let is_host = app.role == Role::Host;

    let current_ball_html = match app.current_number {
        Some(num) => {
            let letter = letter_for(num);
            let cls = letter_color_class(letter);
            format!(
                r#"<div class="bingo-ball-hero {cls}">
                    <span class="hero-ball-letter">{letter}</span>
                    <span class="hero-ball-number">{num:02}</span>
                </div>"#,
            )
        }
        None => r#"<div class="bingo-ball-hero ball-empty">
            <span class="hero-ball-letter">?</span>
            <span class="hero-ball-number">--</span>
        </div>"#
            .to_string(),
    };

    let recent_html = build_recent_balls_html(&app.drawn_numbers);
    let drawn_count = app.drawn_numbers.len();

    let host_draw_controls = if is_host {
        let host_grab_card = if app.my_card.is_none() {
            r#"<button id="btn-toggle-host-card" class="btn btn-soft btn-full">Pegar Cartela para Jogar</button>"#
        } else {
            ""
        };
        let auto_0 = if app.auto_draw_secs == 0 { "active" } else { "" };
        let auto_5 = if app.auto_draw_secs == 5 { "active" } else { "" };
        let auto_8 = if app.auto_draw_secs == 8 { "active" } else { "" };

        format!(
            r#"<div class="host-draw-box">
                <button id="btn-draw-number" class="btn btn-primary btn-xl btn-full">
                    Sortear Número
                </button>
                <div class="auto-draw-row">
                    <span class="auto-label">Sorteio automático:</span>
                    <div class="segmented-group">
                        <button id="btn-auto-0" class="seg-btn {auto_0}">Manual</button>
                        <button id="btn-auto-5" class="seg-btn {auto_5}">5s</button>
                        <button id="btn-auto-8" class="seg-btn {auto_8}">8s</button>
                    </div>
                </div>
                {host_grab_card}
            </div>"#
        )
    } else {
        format!(
            r#"<div class="player-wait-note">
                <span>O dono da sala (<strong>{}</strong>) está sorteando os números.</span>
            </div>"#,
            escape_html(&app.host_name)
        )
    };

    let board_toggle_label = if app.show_caller_board {
        "Ocultar Painel 1–75"
    } else {
        "Ver Painel 1–75"
    };
    let caller_board_html = if app.show_caller_board {
        build_caller_board_html(&app.drawn_numbers)
    } else {
        String::new()
    };

    let caller_panel = format!(
        r#"<section class="panel-card caller-panel">
            <div class="caller-top">
                <span class="section-label">Globo de Sorteio</span>
                <span class="drawn-counter">{drawn_count} / 75</span>
            </div>
            <div class="ball-stage">
                {current_ball_html}
            </div>
            <div class="recent-strip">
                <span class="recent-label">Últimos sorteados</span>
                <div class="recent-balls">{recent_html}</div>
            </div>
            {host_draw_controls}
            <div class="board-toggle-wrap">
                <button id="btn-toggle-board" class="btn btn-ghost btn-sm btn-full">{board_toggle_label}</button>
            </div>
            {caller_board_html}
        </section>"#
    );

    let card_panel = match app.my_card.as_ref() {
        Some(card) => build_card_panel(
            card,
            &app.drawn_numbers,
            app.mode,
            GamePhase::Playing,
            app.current_number,
            app.invalid_cell_idx,
        ),
        None => r#"<section class="panel-card spectator-card">
            <h3>Você está só sorteando</h3>
            <p class="muted-text">Acompanhe o progresso dos jogadores ao lado ou clique em <strong>Pegar Cartela para Jogar</strong> para entrar na disputa!</p>
        </section>"#
            .to_string(),
    };

    let players_panel = build_players_panel(&app.players, &app.my_id, app.phase);

    format!(
        r#"<div class="room-playing-layout">
            <div class="col-caller">{caller_panel}</div>
            <div class="col-card">{card_panel}</div>
            <div class="col-players">{players_panel}</div>
        </div>"#
    )
}

fn build_finished_html(app: &App) -> String {
    let winner_html = if let Some(w) = app.winner.as_ref() {
        let is_me = w.player_id == app.my_id;
        let heading = if is_me {
            "Parabéns! Você venceu o Bingo!"
        } else {
            "Temos um vencedor!"
        };
        let card_mini = build_card_panel(
            &w.card,
            &app.drawn_numbers,
            app.mode,
            GamePhase::Finished,
            None,
            None,
        );

        let host_next_btn = if app.role == Role::Host {
            r#"<button id="btn-new-round" class="btn btn-primary btn-lg">Iniciar Nova Rodada</button>"#
        } else {
            r#"<p class="muted-text">Aguardando o dono da sala abrir a próxima rodada...</p>"#
        };

        format!(
            r#"<section class="panel-card winner-showcase">
                <div class="winner-badge">BINGO CONFIRMADO</div>
                <h2>{heading}</h2>
                <p class="winner-details">
                    <strong>{name}</strong> completou <strong>{pattern}</strong> após {count} bolas sorteadas.
                </p>
                <div class="winner-actions">
                    {host_next_btn}
                </div>
                <div class="winner-card-wrap">
                    {card_mini}
                </div>
            </section>"#,
            name = escape_html(&w.player_name),
            pattern = escape_html(&w.pattern_label),
            count = app.drawn_numbers.len(),
        )
    } else {
        String::new()
    };

    let players_panel = build_players_panel(&app.players, &app.my_id, app.phase);

    format!(
        r#"<div class="room-finished-layout">
            <div class="finished-main">{winner_html}</div>
            <aside class="finished-side">{players_panel}</aside>
        </div>"#
    )
}

fn build_card_panel(
    card: &BingoCard,
    drawn_numbers: &[u8],
    mode: BingoMode,
    phase: GamePhase,
    current_number: Option<u8>,
    invalid_cell_idx: Option<usize>,
) -> String {
    let win_opt = card.check_win(drawn_numbers, mode);
    let winning_indices: Vec<usize> = win_opt
        .as_ref()
        .map(|w| w.winning_indices.clone())
        .unwrap_or_default();

    let mut cells_html = String::new();
    for idx in 0..25 {
        let num = card.numbers[idx];
        let is_free = idx == 12;
        let is_marked = card.marked[idx];
        let is_latest_drawn = !is_free && current_number == Some(num);
        let is_invalid = invalid_cell_idx == Some(idx);
        let is_win_cell = winning_indices.contains(&idx);

        let mut classes = vec!["bingo-cell"];
        if is_free {
            classes.push("cell-free");
        }
        if is_marked {
            classes.push("cell-marked");
        }
        if is_latest_drawn && !is_marked {
            classes.push("cell-hint-pulse");
        }
        if is_invalid {
            classes.push("cell-shake");
        }
        if is_win_cell {
            classes.push("cell-winner");
        }

        let label = if is_free {
            r#"<span class="free-star">★</span><span class="free-text">LIVRE</span>"#.to_string()
        } else {
            format!(r#"<span class="cell-num">{:02}</span>"#, num)
        };

        let interactive_attr = if phase == GamePhase::Playing && !is_free {
            format!(r#"data-cell-idx="{}" role="button" tabindex="0""#, idx)
        } else {
            String::new()
        };

        cells_html.push_str(&format!(
            r#"<div class="{cls}" {interactive_attr}>
                {label}
                <span class="dauber-ring" aria-hidden="true"></span>
            </div>"#,
            cls = classes.join(" "),
        ));
    }

    let footer_html = match phase {
        GamePhase::Lobby => r#"<div class="card-footer-actions">
            <span class="card-hint">Você pode trocar de cartela antes da partida começar.</span>
            <button id="btn-regen-card" class="btn btn-soft btn-sm">Gerar Nova Cartela</button>
        </div>"#
            .to_string(),
        GamePhase::Playing => {
            let marked = card.marked_count();
            let rem = card.remaining_to_win(drawn_numbers, mode);
            let rem_text = if rem == 0 {
                "Cartela pronta! Grite Bingo!".to_string()
            } else if rem == 1 {
                "Falta apenas 1 número!".to_string()
            } else {
                format!("Faltam {} para bater", rem)
            };
            let ready_cls = if win_opt.is_some() {
                "btn-bingo-ready"
            } else {
                "btn-bingo-idle"
            };
            format!(
                r#"<div class="card-footer-playing">
                    <div class="card-progress-meta">
                        <span>Marcados: <strong>{marked}/25</strong></span>
                        <span class="rem-badge">{rem_text}</span>
                    </div>
                    <button id="btn-claim-bingo" class="btn {ready_cls} btn-xl btn-full">
                        GRITAR BINGO!
                    </button>
                </div>"#
            )
        }
        GamePhase::Finished => String::new(),
    };

    let title = if phase == GamePhase::Finished {
        "Cartela Vencedora"
    } else {
        "Minha Cartela"
    };

    format!(
        r#"<section class="panel-card bingo-card-panel">
            <div class="card-panel-head">
                <h3>{title}</h3>
                <span class="card-mode-hint">{mode_label}</span>
            </div>
            <div class="bingo-board" id="bingo-card-grid">
                <div class="bingo-header-row" aria-hidden="true">
                    <div class="bh-cell ball-b">B</div>
                    <div class="bh-cell ball-i">I</div>
                    <div class="bh-cell ball-n">N</div>
                    <div class="bh-cell ball-g">G</div>
                    <div class="bh-cell ball-o">O</div>
                </div>
                <div class="bingo-cells-grid">
                    {cells_html}
                </div>
            </div>
            {footer_html}
        </section>"#,
        mode_label = mode.short_label(),
    )
}

fn build_players_panel(players: &[crate::protocol::PlayerSummary], my_id: &str, phase: GamePhase) -> String {
    let mut rows = String::new();
    for p in players {
        let initial = p
            .name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        let is_me = p.id == my_id;
        let me_tag = if is_me { " (Você)" } else { "" };
        let host_tag = if p.is_host {
            r#"<span class="mini-tag tag-host">Dono</span>"#
        } else {
            ""
        };
        let status_dot = if p.connected {
            "dot-online"
        } else {
            "dot-offline"
        };

        let progress = if !p.has_card {
            r#"<span class="player-sub">Apresentando</span>"#.to_string()
        } else if phase == GamePhase::Lobby {
            r#"<span class="player-sub">Com cartela</span>"#.to_string()
        } else if p.remaining_to_win == 0 {
            r#"<span class="player-sub sub-hot">Pronto para Bingo!</span>"#.to_string()
        } else if p.remaining_to_win == 1 {
            format!(
                r#"<span class="player-sub sub-warm">{}/25 • Falta 1!</span>"#,
                p.marked_count
            )
        } else {
            format!(
                r#"<span class="player-sub">{}/25 marcados</span>"#,
                p.marked_count
            )
        };

        rows.push_str(&format!(
            r#"<li class="player-row">
                <div class="player-avatar">{initial}<span class="avatar-dot {status_dot}"></span></div>
                <div class="player-info">
                    <div class="player-name-line">
                        <strong>{name}{me_tag}</strong>
                        {host_tag}
                    </div>
                    {progress}
                </div>
            </li>"#,
            initial = escape_html(&initial),
            name = escape_html(&p.name),
        ));
    }

    format!(
        r#"<section class="panel-card players-panel">
            <div class="card-panel-head">
                <h3>Jogadores na Sala</h3>
                <span class="count-pill">{count}</span>
            </div>
            <ul class="players-list">
                {rows}
            </ul>
        </section>"#,
        count = players.len(),
    )
}

fn build_recent_balls_html(drawn: &[u8]) -> String {
    if drawn.is_empty() {
        return r#"<span class="muted-text">Nenhuma bola ainda</span>"#.to_string();
    }
    let mut out = String::new();
    for &num in drawn.iter().rev().take(6) {
        let letter = letter_for(num);
        let cls = letter_color_class(letter);
        out.push_str(&format!(
            r#"<span class="recent-ball {cls}" title="{letter}-{num:02}">{letter}{num:02}</span>"#
        ));
    }
    out
}

fn build_caller_board_html(drawn: &[u8]) -> String {
    let ranges = [
        ('B', "ball-b", 1u8..=15u8),
        ('I', "ball-i", 16u8..=30u8),
        ('N', "ball-n", 31u8..=45u8),
        ('G', "ball-g", 46u8..=60u8),
        ('O', "ball-o", 61u8..=75u8),
    ];
    let mut cols = String::new();
    for (letter, cls, range) in ranges {
        let mut nums = String::new();
        for n in range {
            let hit_cls = if drawn.contains(&n) { "cb-hit" } else { "" };
            nums.push_str(&format!(r#"<span class="cb-num {hit_cls}">{:02}</span>"#, n));
        }
        cols.push_str(&format!(
            r#"<div class="cb-col">
                <div class="cb-head {cls}">{letter}</div>
                <div class="cb-nums">{nums}</div>
            </div>"#
        ));
    }
    format!(r#"<div class="caller-board-75">{cols}</div>"#)
}

fn bind_home_events(doc: &Document) {
    add_listener(doc, "input-create-name", "input", |e| {
        if let Some(target) = e.target() {
            if let Ok(input) = target.dyn_into::<HtmlInputElement>() {
                let val = input.value();
                sync_other_name_input("input-join-name", &val);
                with_app(|app| app.my_name = val);
            }
        }
    });

    add_listener(doc, "input-join-name", "input", |e| {
        if let Some(target) = e.target() {
            if let Ok(input) = target.dyn_into::<HtmlInputElement>() {
                let val = input.value();
                sync_other_name_input("input-create-name", &val);
                with_app(|app| app.my_name = val);
            }
        }
    });

    add_listener(doc, "input-room-code", "input", |e| {
        if let Some(target) = e.target() {
            if let Ok(input) = target.dyn_into::<HtmlInputElement>() {
                let upper = input.value().to_uppercase();
                input.set_value(&upper);
                with_app(|app| app.join_code_input = upper);
            }
        }
    });

    add_listener(doc, "select-create-mode", "change", |e| {
        if let Some(target) = e.target() {
            if let Ok(sel) = target.dyn_into::<HtmlSelectElement>() {
                let mode = if sel.value() == "full" {
                    BingoMode::FullCard
                } else {
                    BingoMode::LineOrDiagonal
                };
                with_app(|app| app.create_mode = mode);
            }
        }
    });

    add_listener(doc, "chk-host-card", "change", |e| {
        if let Some(target) = e.target() {
            if let Ok(chk) = target.dyn_into::<HtmlInputElement>() {
                let checked = chk.checked();
                with_app(|app| app.host_wants_card_on_create = checked);
            }
        }
    });

    add_listener(doc, "btn-create-room", "click", |_| {
        with_app(|app| app.create_room());
    });

    add_listener(doc, "btn-join-room", "click", |_| {
        with_app(|app| app.join_room());
    });

    add_listener(doc, "input-create-name", "keydown", |e| {
        if let Ok(ke) = e.dyn_into::<web_sys::KeyboardEvent>() {
            if ke.key() == "Enter" {
                ke.prevent_default();
                with_app(|app| app.create_room());
            }
        }
    });

    add_listener(doc, "input-join-name", "keydown", |e| {
        if let Ok(ke) = e.dyn_into::<web_sys::KeyboardEvent>() {
            if ke.key() == "Enter" {
                ke.prevent_default();
                with_app(|app| app.join_room());
            }
        }
    });

    add_listener(doc, "input-room-code", "keydown", |e| {
        if let Ok(ke) = e.dyn_into::<web_sys::KeyboardEvent>() {
            if ke.key() == "Enter" {
                ke.prevent_default();
                with_app(|app| app.join_room());
            }
        }
    });
}

fn sync_other_name_input(other_id: &str, val: &str) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        if let Some(el) = doc.get_element_by_id(other_id) {
            if let Ok(input) = el.dyn_into::<HtmlInputElement>() {
                input.set_value(val);
            }
        }
    }
}

fn bind_room_events(doc: &Document, phase: GamePhase, has_card: bool) {
    add_listener(doc, "btn-leave-room", "click", |_| {
        with_app(|app| app.leave_room());
    });

    add_listener(doc, "btn-copy-link", "click", |_| {
        with_app(|app| {
            let link = share_url_for_room(&app.room_code);
            copy_text_to_clipboard(&link);
            app.push_toast("success", "Link copiado!", "Envie o link para quem for jogar.");
        });
    });

    add_listener(doc, "btn-copy-code", "click", |_| {
        with_app(|app| {
            let code = app.room_code.clone();
            copy_text_to_clipboard(&code);
            app.push_toast("success", "Código copiado!", format!("Código {} copiado.", code));
        });
    });

    add_listener(doc, "btn-toggle-mute", "click", |_| {
        with_app(|app| {
            app.muted = !app.muted;
        });
        render_now();
    });

    add_listener(doc, "btn-enable-notif", "click", |_| {
        audio::request_notification_permission();
        with_app(|app| {
            app.push_toast(
                "info",
                "Permissão solicitada",
                "Autorize notificações no navegador para receber alertas em outras abas.",
            );
        });
    });

    add_listener(doc, "select-lobby-mode", "change", |e| {
        if let Some(target) = e.target() {
            if let Ok(sel) = target.dyn_into::<HtmlSelectElement>() {
                let mode = if sel.value() == "full" {
                    BingoMode::FullCard
                } else {
                    BingoMode::LineOrDiagonal
                };
                with_app(|app| app.set_host_mode(mode));
            }
        }
    });

    add_listener(doc, "btn-start-game", "click", |_| {
        with_app(|app| app.start_game());
    });

    add_listener(doc, "btn-toggle-host-card", "click", |_| {
        with_app(|app| app.toggle_host_card());
    });

    add_listener(doc, "btn-regen-card", "click", |_| {
        with_app(|app| app.regenerate_my_card());
    });

    add_listener(doc, "btn-draw-number", "click", |_| {
        with_app(|app| app.draw_number());
    });

    add_listener(doc, "btn-auto-0", "click", |_| {
        with_app(|app| app.set_auto_draw(0));
    });
    add_listener(doc, "btn-auto-5", "click", |_| {
        with_app(|app| app.set_auto_draw(5));
    });
    add_listener(doc, "btn-auto-8", "click", |_| {
        with_app(|app| app.set_auto_draw(8));
    });

    add_listener(doc, "btn-toggle-board", "click", |_| {
        with_app(|app| {
            app.show_caller_board = !app.show_caller_board;
        });
        render_now();
    });

    add_listener(doc, "btn-claim-bingo", "click", |_| {
        with_app(|app| app.claim_bingo());
    });

    add_listener(doc, "btn-new-round", "click", |_| {
        with_app(|app| app.start_new_round());
    });

    // Event delegation on #bingo-card-grid for clicking cells during Playing phase
    if phase == GamePhase::Playing && has_card {
        add_listener(doc, "bingo-card-grid", "click", |e| {
            let Some(target) = e.target() else {
                return;
            };
            let Ok(el) = target.dyn_into::<Element>() else {
                return;
            };
            if let Ok(Some(cell)) = el.closest("[data-cell-idx]") {
                if let Some(idx_str) = cell.get_attribute("data-cell-idx") {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        with_app(|app| app.click_card_cell(idx));
                    }
                }
            }
        });
        add_listener(doc, "bingo-card-grid", "keydown", |e| {
            let Ok(ke) = e.dyn_into::<web_sys::KeyboardEvent>() else {
                return;
            };
            let key = ke.key();
            if key != "Enter" && key != " " {
                return;
            }
            if let Some(target) = ke.target() {
                if let Ok(el) = target.dyn_into::<HtmlElement>() {
                    if let Some(idx_str) = el.get_attribute("data-cell-idx") {
                        if let Ok(idx) = idx_str.parse::<usize>() {
                            ke.prevent_default();
                            with_app(|app| app.click_card_cell(idx));
                        }
                    }
                }
            }
        });
    }
}
