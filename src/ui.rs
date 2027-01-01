use std::cell::{Cell, RefCell};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{
    Document, Element, Event, HtmlElement, HtmlInputElement, PointerEvent, TouchEvent,
};

use crate::app::{
    render_now, share_url_for_room, with_app, with_app_ref, App, AppView,
    HomeTab, Role, RoomTab, SlideDir,
};
use crate::audio;
use crate::platform;
use crate::scene;
use crate::bingo::{letter_color_class, letter_for, BingoCard, BingoMode, GamePhase};

fn consume_slide_class(app: &App) -> &'static str {
    match app.pending_slide.take() {
        Some(SlideDir::FromRight) => "slide-from-right",
        Some(SlideDir::FromLeft) => "slide-from-left",
        None => "",
    }
}

thread_local! {
    static UI_CLOSURES: RefCell<Vec<Closure<dyn FnMut(Event)>>> = RefCell::new(Vec::new());
    static LAST_ANIMATED_DRAW_SEQ: Cell<u64> = const { Cell::new(0) };
}

fn should_animate_ball_reveal(app: &App) -> bool {
    let cur_seq = app.last_draw_alert.as_ref().map(|a| a.seq).unwrap_or(0);
    if cur_seq == 0 {
        LAST_ANIMATED_DRAW_SEQ.with(|c| c.set(0));
        return false;
    }
    if app.is_rolling {
        return false;
    }
    LAST_ANIMATED_DRAW_SEQ.with(|c| {
        if c.get() != cur_seq {
            c.set(cur_seq);
            true
        } else {
            false
        }
    })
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
        let animate_ball = should_animate_ball_reveal(app);
        let html = match app.view {
            AppView::Home => build_home_html(app),
            AppView::Room => build_room_html(app, animate_ball),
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
        attach_scene(app);
    });
}

/// Qual cena 3D a tela atual mostra. `None` quando não há cena nela.
fn scene_mode(app: &App) -> Option<scene::Mode> {
    let mode = match (app.view, app.phase, app.room_tab) {
        (AppView::Home, _, _) => scene::Mode::Home,
        (_, GamePhase::Finished, _) => scene::Mode::Winner,
        (_, GamePhase::Playing, RoomTab::Draw) => scene::Mode::Globe,
        (_, GamePhase::Playing, _) => scene::Mode::Rail,
        (_, GamePhase::Lobby, _) => return None,
    };
    scene::available().then_some(mode)
}

fn attach_scene(app: &App) {
    let Some(mode) = scene_mode(app) else {
        return;
    };
    let winning = app
        .winner
        .as_ref()
        .filter(|_| mode == scene::Mode::Winner)
        .map(|w| {
            w.winning_indices
                .iter()
                .map(|&i| w.card.numbers[i])
                .filter(|&n| n != 0)
                .take(12)
                .collect()
        })
        .unwrap_or_default();
    scene::attach(scene::SceneInput {
        mode,
        drawn: app.drawn_numbers.clone(),
        rolling: app.is_rolling,
        winning,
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

fn build_mode_picker_html(prefix: &str, selected: BingoMode) -> String {
    let line_active = if selected == BingoMode::LineOrDiagonal {
        "active"
    } else {
        ""
    };
    let full_active = if selected == BingoMode::FullCard {
        "active"
    } else {
        ""
    };
    let line_checked = if selected == BingoMode::LineOrDiagonal {
        "true"
    } else {
        "false"
    };
    let full_checked = if selected == BingoMode::FullCard {
        "true"
    } else {
        "false"
    };

    // Mini 5x5 paper Bingo card SVG highlighting a winning row (row 2)
    let svg_line = r##"<svg class="mode-card-svg" viewBox="0 0 64 64" aria-hidden="true">
        <rect x="4" y="4" width="56" height="56" rx="7" fill="#fdf9ef" stroke="#403426" stroke-width="2.5"/>
        <rect x="4" y="4" width="56" height="11" rx="5" fill="#1d8a62"/>
        <line x1="4" y1="15" x2="60" y2="15" stroke="#403426" stroke-width="2"/>
        <g stroke="#b9a78c" stroke-width="1">
            <line x1="15.2" y1="15" x2="15.2" y2="60"/>
            <line x1="26.4" y1="15" x2="26.4" y2="60"/>
            <line x1="37.6" y1="15" x2="37.6" y2="60"/>
            <line x1="48.8" y1="15" x2="48.8" y2="60"/>
            <line x1="4" y1="24" x2="60" y2="24"/>
            <line x1="4" y1="33" x2="60" y2="33"/>
            <line x1="4" y1="42" x2="60" y2="42"/>
            <line x1="4" y1="51" x2="60" y2="51"/>
        </g>
        <rect x="6" y="25" width="52" height="7" rx="3" fill="#e6532f" opacity="0.22"/>
        <g fill="#e6532f">
            <circle cx="9.6" cy="28.5" r="2.8"/>
            <circle cx="20.8" cy="28.5" r="2.8"/>
            <circle cx="32.0" cy="28.5" r="2.8"/>
            <circle cx="43.2" cy="28.5" r="2.8"/>
            <circle cx="54.4" cy="28.5" r="2.8"/>
        </g>
        <circle cx="32.0" cy="37.5" r="2.5" fill="#d49312"/>
        <circle cx="20.8" cy="46.5" r="2.3" fill="#1d8a62" opacity="0.65"/>
        <circle cx="43.2" cy="19.5" r="2.3" fill="#1d8a62" opacity="0.65"/>
    </svg>"##;

    // Mini 5x5 paper Bingo card SVG with all 25 cells stamped
    let mut full_dots = String::new();
    for r in 0..5 {
        for c in 0..5 {
            let cx = 9.6 + (c as f32) * 11.2;
            let cy = 19.5 + (r as f32) * 9.0;
            let color = if r == 2 && c == 2 { "#d49312" } else { "#1d8a62" };
            full_dots.push_str(&format!(
                r#"<circle cx="{:.1}" cy="{:.1}" r="2.6" fill="{}"/>"#,
                cx, cy, color
            ));
        }
    }
    let svg_full = format!(
        r##"<svg class="mode-card-svg" viewBox="0 0 64 64" aria-hidden="true">
            <rect x="4" y="4" width="56" height="56" rx="7" fill="#fdf9ef" stroke="#403426" stroke-width="2.5"/>
            <rect x="4" y="4" width="56" height="11" rx="5" fill="#e6532f"/>
            <line x1="4" y1="15" x2="60" y2="15" stroke="#403426" stroke-width="2"/>
            <g stroke="#b9a78c" stroke-width="1">
                <line x1="15.2" y1="15" x2="15.2" y2="60"/>
                <line x1="26.4" y1="15" x2="26.4" y2="60"/>
                <line x1="37.6" y1="15" x2="37.6" y2="60"/>
                <line x1="48.8" y1="15" x2="48.8" y2="60"/>
                <line x1="4" y1="24" x2="60" y2="24"/>
                <line x1="4" y1="33" x2="60" y2="33"/>
                <line x1="4" y1="42" x2="60" y2="42"/>
                <line x1="4" y1="51" x2="60" y2="51"/>
            </g>
            {full_dots}
        </svg>"##
    );

    format!(
        r#"<div class="mode-picker-grid" role="radiogroup" aria-label="Modo de jogo">
            <button type="button" id="{prefix}-line" class="mode-option-card {line_active}" role="radio" aria-checked="{line_checked}">
                <span class="mode-check-dot" aria-hidden="true"></span>
                {svg_line}
                <span class="mode-option-title">Quina</span>
                <span class="mode-option-sub">Linha, coluna ou diagonal</span>
            </button>
            <button type="button" id="{prefix}-full" class="mode-option-card {full_active}" role="radio" aria-checked="{full_checked}">
                <span class="mode-check-dot" aria-hidden="true"></span>
                {svg_full}
                <span class="mode-option-title">Cartela Cheia</span>
                <span class="mode-option-sub">Todos os 25 números</span>
            </button>
        </div>"#
    )
}

fn build_home_html(app: &App) -> String {
    let name_esc = escape_html(&app.my_name);
    let code_esc = escape_html(&app.join_code_input);
    let has_invite = !app.join_code_input.trim().is_empty();

    let invite_banner = if has_invite {
        format!(
            r#"<div class="invite-banner">
                <span>Convite para a sala <strong>{}</strong>. Digite seu nome e entre!</span>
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

    let tab_join_active = if app.home_tab == HomeTab::Join { "active" } else { "" };
    let tab_create_active = if app.home_tab == HomeTab::Create { "active" } else { "" };
    let join_mobile_cls = if app.home_tab == HomeTab::Join { "mobile-show" } else { "mobile-hide" };
    let create_mobile_cls = if app.home_tab == HomeTab::Create { "mobile-show" } else { "mobile-hide" };
    let slide_cls = consume_slide_class(app);

    let resume_banner = match app.resumable_host.as_ref() {
        Some(saved) => format!(
            r#"<div class="resume-banner">
                <div class="resume-info">
                    <span class="role-tag role-tag-host">Sua Sala</span>
                    <div>
                        <strong>Sala {code}</strong>
                        <span class="resume-meta">{count}/75 bolas • {name}</span>
                    </div>
                </div>
                <div class="resume-actions">
                    <button id="btn-resume-host-room" class="btn btn-primary btn-sm" {disabled_attr}>Voltar para Sala</button>
                    <button id="btn-discard-host-room" class="btn btn-ghost btn-xs" title="Descartar sala salva" aria-label="Descartar sala salva">×</button>
                </div>
            </div>"#,
            code = escape_html(&saved.room_code),
            count = saved.drawn_numbers.len(),
            name = escape_html(&saved.host_name),
        ),
        None => String::new(),
    };

    let invite_grid_cls = if has_invite && app.home_tab == HomeTab::Join {
        "invite-focused"
    } else {
        ""
    };

    let brand_balls = match scene_mode(app) {
        Some(mode) => scene::slot_html(mode),
        None => r#"<div class="brand-balls" aria-hidden="true">
                <span class="mini-ball ball-b">B</span>
                <span class="mini-ball ball-i">I</span>
                <span class="mini-ball ball-n">N</span>
                <span class="mini-ball ball-g">G</span>
                <span class="mini-ball ball-o">O</span>
            </div>"#
            .to_string(),
    };

    format!(
        r#"<div class="page-shell home-shell">
            <header class="hero-header">
                <div class="brand-lockup">
                    {brand_balls}
                    <h1>Bingo ao Vivo</h1>
                </div>
                <p class="hero-subtitle">
                    Salas multiplayer em tempo real direto do celular ou PC — 100% WebAssembly &amp; PeerJS.
                </p>
            </header>

            {resume_banner}
            {invite_banner}
            {error_banner}

            <div class="mobile-home-tabs" role="tablist">
                <button id="btn-home-tab-join" class="home-tab-btn {tab_join_active}" role="tab">Entrar na Sala</button>
                <button id="btn-home-tab-create" class="home-tab-btn {tab_create_active}" role="tab">Criar Sala</button>
            </div>

            <main id="home-swipe-area" class="home-grid {invite_grid_cls} {slide_cls}">
                <section class="panel-card player-entry-card {join_highlight} {join_mobile_cls}" aria-labelledby="join-title">
                    <div class="panel-head">
                        <span class="role-tag role-tag-player">Jogador</span>
                        <h2 id="join-title">Entrar em uma Sala</h2>
                        <p>Receba os números sorteados ao vivo e marque sua cartela.</p>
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

                <section class="panel-card host-entry-card {create_mobile_cls}" aria-labelledby="create-title">
                    <div class="panel-head">
                        <span class="role-tag role-tag-host">Dono do Jogo</span>
                        <h2 id="create-title">Criar Nova Sala</h2>
                        <p>Comande o globo de sorteio e jogue junto com sua própria cartela.</p>
                    </div>

                    <div class="form-stack">
                        <label class="field-group" for="input-create-name">
                            <span>Seu nome</span>
                            <input id="input-create-name" type="text" maxlength="24" placeholder="Ex: Ana Paula" value="{name_esc}" autocomplete="name" />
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
            </main>

            <footer class="home-footer">
                <span>Rust WebAssembly</span>
                <span>•</span>
                <span>PeerJS P2P</span>
            </footer>
        </div>"#,
        join_highlight = if has_invite { "card-highlighted" } else { "" }
    )
}

fn icon_link() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>"#
}

fn icon_copy() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>"#
}

fn icon_bell() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>"#
}

fn icon_sound_on() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/></svg>"#
}

fn icon_sound_off() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="23" y1="9" x2="17" y2="15"/><line x1="17" y1="9" x2="23" y2="15"/></svg>"#
}

fn icon_exit() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/></svg>"#
}

fn icon_shuffle() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="16 3 21 3 21 8"/><line x1="4" y1="20" x2="21" y2="3"/><polyline points="21 16 21 21 16 21"/><line x1="15" y1="15" x2="21" y2="21"/><line x1="4" y1="4" x2="9" y2="9"/></svg>"#
}

fn icon_globe() -> &'static str {
    r#"<svg class="ui-icon-sm" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M3.6 9h16.8"/><path d="M3.6 15h16.8"/><path d="M12 3a13 13 0 0 0 0 18"/><path d="M12 3a13 13 0 0 1 0 18"/></svg>"#
}

fn icon_card() -> &'static str {
    r#"<svg class="ui-icon-sm" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="3" width="18" height="18" rx="2"/><line x1="3" y1="9" x2="21" y2="9"/><line x1="9" y1="9" x2="9" y2="21"/><line x1="15" y1="9" x2="15" y2="21"/></svg>"#
}

fn icon_users() -> &'static str {
    r#"<svg class="ui-icon-sm" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>"#
}

fn icon_share() -> &'static str {
    r#"<svg class="ui-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="18" cy="5" r="3"/><circle cx="6" cy="12" r="3"/><circle cx="18" cy="19" r="3"/><line x1="8.6" y1="13.5" x2="15.4" y2="17.5"/><line x1="15.4" y1="6.5" x2="8.6" y2="10.5"/></svg>"#
}

/// (classe CSS, barras acesas, descrição) do indicador de conexão.
fn connection_quality(app: &App) -> (&'static str, String) {
    if !app.is_connected() {
        return ("sig-off", "Reconectando".to_string());
    }
    match app.link.rtt_ms {
        // O dono só tem a sinalização; quem mede latência são os jogadores.
        None => ("sig-3", "Conectado".to_string()),
        Some(ms) if ms < 150 => ("sig-3", format!("Conexão ótima ({ms} ms)")),
        Some(ms) if ms < 400 => ("sig-2", format!("Conexão razoável ({ms} ms)")),
        Some(ms) => ("sig-1", format!("Conexão lenta ({ms} ms)")),
    }
}

pub fn refresh_connection_indicator(app: &App) {
    let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("conn-indicator"))
    else {
        return;
    };
    let (cls, label) = connection_quality(app);
    el.set_class_name(&format!("conn-signal {cls}"));
    let _ = el.set_attribute("title", &label);
    let _ = el.set_attribute("aria-label", &label);
}

fn build_reconnect_banner(app: &App) -> String {
    let (msg, action, cls) = if app.replaced {
        (
            "Sua cartela foi aberta em outra aba ou aparelho.",
            "Usar aqui",
            "",
        )
    } else if app.is_connected() {
        return String::new();
    } else if !platform::is_browser_online() {
        (
            "Você está sem internet. Voltamos sozinhos quando ela voltar.",
            "Tentar",
            "reconnect-offline",
        )
    } else if app.host_left {
        (
            "O dono saiu da sala. Se ele voltar, você reconecta automaticamente.",
            "Tentar",
            "",
        )
    } else if app.role == Role::Host {
        (
            "Reconectando sinal da sala... quem já entrou continua jogando",
            "Reconectar",
            "",
        )
    } else {
        (
            "Reconectando à sala... sua cartela está salva",
            "Reconectar",
            "",
        )
    };
    format!(
        r#"<div id="reconnect-banner" class="reconnect-bar {cls}" role="status">
            <span>{msg}</span>
            <button id="btn-manual-reconnect" class="btn btn-primary btn-xs">{action}</button>
        </div>"#
    )
}

/// QR code como um único `<path>`, gerado localmente (o link da sala não passa por terceiros).
fn build_qr_svg(text: &str) -> String {
    use qrcodegen::{QrCode, QrCodeEcc};
    let Ok(qr) = QrCode::encode_text(text, QrCodeEcc::Medium) else {
        return String::new();
    };
    const QUIET: i32 = 3;
    let size = qr.size() + QUIET * 2;
    let mut path = String::new();
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            if qr.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + QUIET, y + QUIET));
            }
        }
    }
    format!(
        r##"<svg class="invite-qr" viewBox="0 0 {size} {size}" role="img" aria-label="QR code para entrar na sala" shape-rendering="crispEdges"><rect width="{size}" height="{size}" fill="#fff"/><path d="{path}" fill="#2c241b"/></svg>"##
    )
}

fn build_invite_panel(app: &App) -> String {
    let action = if platform::can_share() {
        "Compartilhar convite"
    } else {
        "Copiar link de convite"
    };
    format!(
        r#"<section class="panel-card invite-panel">
            {qr}
            <div class="invite-info">
                <h3>Chame a galera</h3>
                <p>Aponte a câmera para o QR code ou digite o código</p>
                <strong class="invite-code">{code}</strong>
                <button id="btn-share-invite" class="btn btn-soft btn-sm">{ic}<span>{action}</span></button>
            </div>
        </section>"#,
        qr = build_qr_svg(&share_url_for_room(&app.room_code)),
        code = escape_html(&app.room_code),
        ic = icon_share(),
    )
}

fn build_room_html(app: &App, animate_ball: bool) -> String {
    let is_host = app.role == Role::Host;
    let role_badge = if is_host {
        r#"<span class="role-tag role-tag-host">Dono</span>"#
    } else {
        r#"<span class="role-tag role-tag-player">Jogador</span>"#
    };

    let (signal_cls, signal_label) = connection_quality(app);
    let conn_dot = format!(
        r#"<span id="conn-indicator" class="conn-signal {signal_cls}" role="img" title="{signal_label}" aria-label="{signal_label}"><i></i><i></i><i></i></span>"#
    );

    let mute_icon = if app.muted { icon_sound_off() } else { icon_sound_on() };
    let mute_title = if app.muted { "Ativar som" } else { "Silenciar som" };
    let mute_cls = if app.muted { "btn-ghost" } else { "btn-soft" };
    let notif_state = audio::notification_permission_state();
    let notif_btn = if notif_state == "default" || notif_state == "denied" {
        format!(
            r#"<button id="btn-enable-notif" class="icon-btn btn-ghost" title="Ativar notificações" aria-label="Ativar notificações">{}</button>"#,
            icon_bell()
        )
    } else {
        String::new()
    };

    let notif_prompt = if notif_state == "default"
        && !app.notif_prompt_dismissed
        && !app.notif_request_in_flight
    {
        format!(
            r#"<div id="notif-prompt-banner" class="notif-prompt-bar" role="region" aria-label="Permissão de notificações">
                <div class="notif-prompt-text">
                    {bell_ic}
                    <span>Ative as notificações para receber aviso quando sair um número</span>
                </div>
                <div class="notif-prompt-actions">
                    <button id="btn-allow-notif" class="btn btn-primary btn-xs">Permitir</button>
                    <button id="btn-dismiss-notif" class="micro-icon-btn" title="Agora não" aria-label="Dispensar">×</button>
                </div>
            </div>"#,
            bell_ic = icon_bell()
        )
    } else {
        String::new()
    };

    let ball_rail = build_live_ball_rail(app, animate_ball);

    let body = if app.phase == GamePhase::Finished {
        build_finished_html(app)
    } else {
        let tabs_bar = build_room_tabs_html(app);
        let slide_cls = consume_slide_class(app);
        let tab_content = match app.room_tab {
            RoomTab::Card => build_card_tab_html(app),
            RoomTab::Draw => build_draw_tab_html(app, animate_ball),
            RoomTab::Players => format!(
                r#"<div class="players-tab">{}{}</div>"#,
                build_invite_panel(app),
                build_players_panel(&app.players, &app.my_id, app.phase),
            ),
        };
        format!(
            r#"{tabs_bar}
            <div id="room-swipe-area" class="room-tab-stage {slide_cls}">
                {tab_content}
            </div>"#
        )
    };

    let reconnect_banner = build_reconnect_banner(app);

    format!(
        r#"<div class="page-shell room-shell">
            <header class="room-topbar">
                <div class="topbar-left">
                    <div class="room-code-box">
                        {conn_dot}
                        <strong class="room-code-value" id="display-room-code">{code}</strong>
                        <button id="btn-copy-code" class="micro-icon-btn" title="Copiar código" aria-label="Copiar código">{copy_ic}</button>
                    </div>
                    <button id="btn-copy-link" class="icon-btn btn-soft" title="Convidar para a sala" aria-label="Convidar para a sala">{link_ic}</button>
                    {role_badge}
                </div>

                <div class="topbar-right">
                    {notif_btn}
                    <button id="btn-toggle-mute" class="icon-btn {mute_cls}" title="{mute_title}" aria-label="{mute_title}">{mute_icon}</button>
                    <button id="btn-leave-room" class="icon-btn btn-danger-soft" title="Sair da sala" aria-label="Sair da sala">{exit_ic}</button>
                </div>
            </header>

            {reconnect_banner}
            {notif_prompt}
            {ball_rail}
            {body}
        </div>"#,
        code = escape_html(&app.room_code),
        copy_ic = icon_copy(),
        link_ic = icon_link(),
        exit_ic = icon_exit(),
    )
}

fn build_live_ball_rail(app: &App, animate_ball: bool) -> String {
    if app.phase != GamePhase::Playing || app.room_tab == RoomTab::Draw {
        return String::new();
    }

    let drawn_count = app.drawn_numbers.len();
    let recent_slots = build_rail_slots_html(&app.drawn_numbers, !app.is_rolling);
    let drum_cls = if app.is_rolling {
        "rail-drum-mini active"
    } else {
        "rail-drum-mini"
    };

    let mini_drum = format!(
        r#"<div class="{drum_cls}" aria-hidden="true">
            <span class="mini-tumbler t-a ball-b"></span>
            <span class="mini-tumbler t-b ball-i"></span>
            <span class="mini-tumbler t-c ball-n"></span>
            <span class="mini-tumbler t-d ball-g"></span>
            <span class="mini-chute-neck"></span>
        </div>"#
    );

    if let Some(mode) = scene_mode(app) {
        return build_scene_rail(app, mode, &recent_slots, animate_ball);
    }

    if app.is_rolling {
        return format!(
            r#"<div id="ball-rail" class="ball-rail ball-rail-rolling" aria-live="polite">
                {mini_drum}
                <div class="rail-track-surface">
                    <div id="banner-rolling-ball" class="rail-active-ball ball-waiting-sm" aria-label="Sorteando bola">
                        <span class="ball-num">?</span>
                    </div>
                    <div class="rail-history-track">
                        {recent_slots}
                    </div>
                </div>
                <span class="rail-count">{drawn_count}/75</span>
            </div>"#
        );
    }

    match app.current_number {
        Some(num) => {
            let letter = letter_for(num);
            let ball_cls = letter_color_class(letter);
            let on_card = app
                .my_card
                .as_ref()
                .map(|c| c.contains_number(num))
                .unwrap_or(false);
            let hit_cls = if on_card { "rail-ball-hit" } else { "" };
            let emerge_cls = if animate_ball { "ball-emerge-rail" } else { "" };
            let shift_cls = if animate_ball { "rail-track-shift" } else { "" };
            let seq = app.last_draw_alert.as_ref().map(|a| a.seq).unwrap_or(0);
            let jump_btn = if app.role == Role::Host && app.room_tab != RoomTab::Card && on_card {
                r#"<button id="btn-jump-card" class="rail-hit-chip" title="Ir para cartela">Na cartela</button>"#
            } else if on_card {
                r#"<span class="rail-hit-chip">Na cartela</span>"#
            } else {
                ""
            };

            format!(
                r#"<div id="ball-rail" class="ball-rail {hit_cls}" data-seq="{seq}" aria-live="polite">
                    {mini_drum}
                    <div class="rail-track-surface">
                        <div id="banner-rolling-ball" class="rail-active-ball {ball_cls} {hit_cls} {emerge_cls}">
                            <span class="ball-letter">{letter}</span>
                            <span class="ball-num">{num:02}</span>
                        </div>
                        <div class="rail-history-track {shift_cls}">
                            {recent_slots}
                        </div>
                    </div>
                    <div class="rail-end-meta">
                        {jump_btn}
                        <span class="rail-count">{drawn_count}/75</span>
                    </div>
                </div>"#
            )
        }
        None => format!(
            r#"<div id="ball-rail" class="ball-rail ball-rail-empty" aria-live="polite">
                {mini_drum}
                <div class="rail-track-surface">
                    <div id="banner-rolling-ball" class="rail-active-ball ball-empty-sm">
                        <span class="ball-num">--</span>
                    </div>
                    <div class="rail-history-track">
                        {recent_slots}
                    </div>
                </div>
                <span class="rail-count">0/75</span>
            </div>"#
        ),
    }
}

/// Barra da aba Cartela com a bola atual em 3D. O texto ao lado repete o número
/// para leitores de tela e para quem só bate o olho.
fn build_scene_rail(app: &App, mode: scene::Mode, recent_slots: &str, animate_ball: bool) -> String {
    let current = app.current_number.filter(|_| !app.is_rolling);
    let on_card = current
        .zip(app.my_card.as_ref())
        .is_some_and(|(n, c)| c.contains_number(n));
    let (caption, caption_cls) = match current {
        Some(n) => (format!("{}-{:02}", letter_for(n), n), ""),
        None if app.is_rolling => ("Sorteando".to_string(), "rail-caption-soft"),
        None => ("Aguarde".to_string(), "rail-caption-soft"),
    };
    format!(
        r#"<div id="ball-rail" class="ball-rail {hit_cls} {rolling_cls}" data-seq="{seq}">
            {slot}
            <strong class="rail-caption {caption_cls}" aria-live="polite">{caption}</strong>
            <div class="rail-track-surface">
                <div class="rail-history-track {shift_cls}">{recent_slots}</div>
            </div>
            <div class="rail-end-meta">
                {hit_chip}
                <span class="rail-count">{count}/75</span>
            </div>
        </div>"#,
        hit_cls = if on_card { "rail-ball-hit" } else { "" },
        rolling_cls = if app.is_rolling { "ball-rail-rolling" } else { "" },
        seq = app.last_draw_alert.as_ref().map(|a| a.seq).unwrap_or(0),
        slot = scene::slot_html(mode),
        shift_cls = if animate_ball { "rail-track-shift" } else { "" },
        hit_chip = if on_card { r#"<span class="rail-hit-chip">Na cartela</span>"# } else { "" },
        count = app.drawn_numbers.len(),
    )
}

fn build_rail_slots_html(drawn: &[u8], skip_latest: bool) -> String {
    let mut out = String::new();
    let skip = if skip_latest { 1 } else { 0 };
    let history: Vec<u8> = drawn.iter().rev().skip(skip).take(4).copied().collect();
    for i in 0..4 {
        if let Some(&num) = history.get(i) {
            let letter = letter_for(num);
            let cls = letter_color_class(letter);
            out.push_str(&format!(
                r#"<span class="rail-slot-ball {cls}" title="{letter}-{num:02}">{letter}{num:02}</span>"#
            ));
        } else {
            out.push_str(r#"<span class="rail-slot-empty" aria-hidden="true"></span>"#);
        }
    }
    out
}

fn build_room_tabs_html(app: &App) -> String {
    let is_host = app.role == Role::Host;
    let active_card = if app.room_tab == RoomTab::Card { "active" } else { "" };
    let active_draw = if app.room_tab == RoomTab::Draw { "active" } else { "" };
    let active_players = if app.room_tab == RoomTab::Players { "active" } else { "" };

    let player_count = app.players.len();
    let drawn_count = app.drawn_numbers.len();

    let hit_badge = if app.unseen_card_hit {
        r#"<span class="tab-dot-alert" aria-label="Número sorteado na sua cartela"></span>"#
    } else {
        ""
    };

    let card_pill = match app.my_card.as_ref() {
        Some(c) if app.phase == GamePhase::Playing => {
            format!(r#"<span class="tab-pill">{}/25</span>"#, c.marked_count())
        }
        Some(_) => String::new(),
        None => r#"<span class="tab-pill">Pegar</span>"#.to_string(),
    };

    let ic_globe = icon_globe();
    let ic_card = icon_card();
    let ic_users = icon_users();

    if is_host {
        format!(
            r#"<nav class="room-tabs" role="tablist" aria-label="Seções da sala">
                <button id="btn-tab-draw" class="room-tab-btn {active_draw}" role="tab">
                    {ic_globe}
                    <span>Sorteio</span>
                    <span class="tab-pill">{drawn_count}/75</span>
                </button>
                <button id="btn-tab-card" class="room-tab-btn {active_card}" role="tab">
                    {ic_card}
                    <span>Cartela</span>
                    {card_pill}
                    {hit_badge}
                </button>
                <button id="btn-tab-players" class="room-tab-btn {active_players}" role="tab">
                    {ic_users}
                    <span>Sala</span>
                    <span class="tab-pill">{player_count}</span>
                </button>
            </nav>"#
        )
    } else {
        format!(
            r#"<nav class="room-tabs" role="tablist" aria-label="Seções da sala">
                <button id="btn-tab-card" class="room-tab-btn {active_card}" role="tab">
                    {ic_card}
                    <span>Cartela</span>
                    {card_pill}
                </button>
                <button id="btn-tab-draw" class="room-tab-btn {active_draw}" role="tab">
                    {ic_globe}
                    <span>Bolas</span>
                    <span class="tab-pill">{drawn_count}/75</span>
                </button>
                <button id="btn-tab-players" class="room-tab-btn {active_players}" role="tab">
                    {ic_users}
                    <span>Sala</span>
                    <span class="tab-pill">{player_count}</span>
                </button>
            </nav>"#
        )
    }
}

fn build_card_tab_html(app: &App) -> String {
    let lobby_chip = if app.phase == GamePhase::Lobby {
        if app.role == Role::Host {
            r#"<div class="lobby-mini-bar">
                <span class="mode-pill">Modo: <strong>{}</strong></span>
                <button id="btn-go-start" class="btn btn-primary btn-xs">Iniciar</button>
            </div>"#
                .replace("{}", app.mode.short_label())
        } else {
            format!(
                r#"<div class="lobby-mini-bar">
                    <span class="mode-pill">{}</span>
                    <span class="wait-pill">Aguardando {}</span>
                </div>"#,
                app.mode.short_label(),
                escape_html(&app.host_name),
            )
        }
    } else {
        String::new()
    };

    let card_body = match app.my_card.as_ref() {
        Some(card) => build_card_panel(
            card,
            &app.drawn_numbers,
            app.mode,
            app.phase,
            app.current_number,
            app.invalid_cell_idx,
            app.fresh_mark.take(),
        ),
        None => r#"<section class="panel-card spectator-card">
            <h3>Modo Apresentador</h3>
            <button id="btn-toggle-host-card" class="btn btn-primary btn-lg">Pegar Cartela para Jogar</button>
        </section>"#
            .to_string(),
    };

    let host_remove_btn = if app.role == Role::Host && app.phase == GamePhase::Lobby && app.my_card.is_some() {
        r#"<div class="below-card-link">
            <button id="btn-toggle-host-card" class="btn btn-ghost btn-xs">Remover minha cartela</button>
        </div>"#
    } else {
        ""
    };

    format!(
        r#"<div class="card-focus-wrap">
            {lobby_chip}
            {card_body}
            {host_remove_btn}
        </div>"#
    )
}

fn build_globe_cage_balls_html(drawn: &[u8]) -> String {
    let mut remaining: Vec<u8> = (1u8..=75).filter(|n| !drawn.contains(n)).collect();
    // Deterministic mixed order so B/I/N/G/O colors are naturally intermingled
    remaining.sort_by_key(|&n| ((n as u16).wrapping_mul(53).wrapping_add(17)) % 79);

    let mut slots: Vec<(f32, f32)> = Vec::with_capacity(75);
    let rows: &[(f32, usize, f32)] = &[
        (88.5, 4, 24.0),
        (82.6, 6, 42.0),
        (76.7, 8, 58.0),
        (70.8, 9, 68.0),
        (64.9, 10, 74.0),
        (59.0, 10, 78.0),
        (53.1, 10, 80.0),
        (47.2, 10, 79.0),
        (41.3, 8, 66.0),
    ];
    for &(yc, count, span) in rows {
        for i in 0..count {
            let frac = if count <= 1 {
                0.5
            } else {
                i as f32 / (count - 1) as f32
            };
            let xc = 50.0 + (frac - 0.5) * span;
            slots.push((xc, yc));
        }
    }

    let mut out = String::with_capacity(remaining.len() * 110);
    for (idx, &num) in remaining.iter().enumerate() {
        let (xc, yc) = slots.get(idx).copied().unwrap_or((50.0, 50.0));
        let jx = (((num.wrapping_mul(19) % 7) as f32) - 3.0) * 0.36;
        let jy = (((num.wrapping_mul(31) % 7) as f32) - 3.0) * 0.36;
        let left = (xc - 4.9 + jx).clamp(6.0, 84.0);
        let top = (yc - 4.9 + jy).clamp(8.0, 86.0);
        let letter = letter_for(num);
        let color_cls = letter_color_class(letter);
        let sw = (num as usize + idx) % 12;
        let delay = ((num as usize * 7) % 18) as f32 * 0.03;
        let z = 1 + (num % 3);
        out.push_str(&format!(
            r#"<span class="cage-ball {color_cls} sw-{sw}" style="left:{left:.1}%;top:{top:.1}%;animation-delay:-{delay:.2}s;z-index:{z};">{num:02}</span>"#
        ));
    }
    out
}

fn build_globe_drum_html(
    rolling: bool,
    hero_ball_html: &str,
    drawn: &[u8],
    animate_ball: bool,
) -> String {
    let rolling_cls = if rolling { "rolling" } else { "" };
    let cage_balls = build_globe_cage_balls_html(drawn);
    let track_tail = build_rail_slots_html(drawn, !rolling);
    let shift_cls = if animate_ball && !rolling {
        "rail-track-shift"
    } else {
        ""
    };
    format!(
        r#"<div class="bingo-globe-drum {rolling_cls}">
            <div class="globe-glass-sphere">
                <div class="globe-cage-spokes" aria-hidden="true"></div>
                {cage_balls}
                <div class="globe-highlight" aria-hidden="true"></div>
            </div>
            <div class="globe-exit-chute">
                <div class="chute-funnel" aria-hidden="true"></div>
                <div class="globe-exit-track">
                    {hero_ball_html}
                    <div class="exit-track-tail {shift_cls}">{track_tail}</div>
                </div>
            </div>
        </div>"#
    )
}

fn build_draw_tab_html(app: &App, animate_ball: bool) -> String {
    if app.phase == GamePhase::Lobby {
        if app.role == Role::Host {
            let mode_picker = build_mode_picker_html("btn-lobby-mode", app.mode);
            let toggle_card_label = if app.my_card.is_some() {
                "Remover Minha Cartela"
            } else {
                "Pegar Cartela para Jogar"
            };
            return format!(
                r#"<div class="draw-tab-grid">
                    <section class="panel-card lobby-control-card">
                        <h2>Preparar Partida</h2>
                        <div class="lobby-actions-grid">
                            <div class="field-group">
                                <span>Modo de jogo</span>
                                {mode_picker}
                            </div>

                            <button id="btn-start-game" class="btn btn-primary btn-xl btn-full">Iniciar Partida</button>
                            <button id="btn-toggle-host-card" class="btn btn-soft btn-full">{toggle_card_label}</button>
                        </div>
                    </section>
                    <div class="lobby-side">
                        {invite}
                        {players}
                    </div>
                </div>"#,
                invite = build_invite_panel(app),
                players = build_players_panel(&app.players, &app.my_id, app.phase),
            );
        } else {
            return format!(
                r#"<div class="draw-tab-single">
                    <section class="panel-card">
                        <div class="card-panel-head">
                            <h3>Painel 1–75</h3>
                            <span class="count-pill">0 / 75</span>
                        </div>
                        {board}
                    </section>
                </div>"#,
                board = build_caller_board_html(&app.drawn_numbers)
            );
        }
    }

    // GamePhase::Playing
    let is_host = app.role == Role::Host;

    let hero_ball_html = if app.is_rolling {
        r#"<div id="hero-rolling-ball" class="bingo-ball-hero ball-waiting" aria-label="Sorteando bola">
            <span class="hero-ball-waiting-q">?</span>
        </div>"#
            .to_string()
    } else {
        match app.current_number {
            Some(num) => {
                let letter = letter_for(num);
                let cls = letter_color_class(letter);
                let emerge_cls = if animate_ball { "ball-emerge-hero" } else { "" };
                format!(
                    r#"<div id="hero-rolling-ball" class="bingo-ball-hero {cls} {emerge_cls}">
                        <span class="hero-ball-letter">{letter}</span>
                        <span class="hero-ball-number">{num:02}</span>
                    </div>"#
                )
            }
            None => r#"<div id="hero-rolling-ball" class="bingo-ball-hero ball-empty">
                <span class="hero-ball-letter">?</span>
                <span class="hero-ball-number">--</span>
            </div>"#
                .to_string(),
        }
    };

    let drum_html = match scene_mode(app) {
        Some(mode) => {
            let status = match app.current_number {
                _ if app.is_rolling => "Sorteando bola".to_string(),
                Some(n) => format!("Bola {}-{:02}", letter_for(n), n),
                None => "Nenhuma bola sorteada".to_string(),
            };
            format!(
                r#"{}<span class="sr-only" aria-live="polite">{status}</span>"#,
                scene::slot_html(mode)
            )
        }
        None => build_globe_drum_html(
            app.is_rolling,
            &hero_ball_html,
            &app.drawn_numbers,
            animate_ball,
        ),
    };
    let drawn_count = app.drawn_numbers.len();
    let hit_card_btn = if !app.is_rolling {
        match (app.current_number, app.my_card.as_ref()) {
            (Some(num), Some(card)) if card.contains_number(num) => {
                r#"<button id="btn-jump-card" class="rail-hit-chip" title="Ir para cartela">Na cartela</button>"#
            }
            _ => "",
        }
    } else {
        ""
    };

    let host_draw_controls = if is_host {
        let draw_disabled = if app.is_rolling { "disabled" } else { "" };
        let draw_label = if app.is_rolling {
            "Sorteando..."
        } else {
            "Sortear Bola"
        };
        let host_grab_card = if app.my_card.is_none() {
            r#"<button id="btn-toggle-host-card" class="btn btn-soft btn-full">Pegar Cartela</button>"#
        } else {
            ""
        };
        let auto_0 = if app.auto_draw_secs == 0 { "active" } else { "" };
        let auto_5 = if app.auto_draw_secs == 5 { "active" } else { "" };
        let auto_8 = if app.auto_draw_secs == 8 { "active" } else { "" };

        format!(
            r#"<div class="host-draw-box">
                <button id="btn-draw-number" class="btn btn-primary btn-xl btn-full" {draw_disabled}>
                    {draw_label}
                </button>
                <div class="auto-draw-row">
                    <span class="auto-label">Auto:</span>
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
        String::new()
    };

    let caller_panel = format!(
        r#"<section class="panel-card caller-panel">
            <div class="caller-top">
                <span class="section-label">Globo de Sorteio</span>
                <div class="caller-top-meta">
                    {hit_card_btn}
                    <span class="drawn-counter">{drawn_count} / 75</span>
                </div>
            </div>
            <div class="ball-stage">
                {drum_html}
            </div>
            {host_draw_controls}
        </section>"#
    );

    let board_panel = format!(
        r#"<section class="panel-card">
            <div class="card-panel-head">
                <h3>Painel 1–75</h3>
                <span class="count-pill">{drawn_count} / 75</span>
            </div>
            {board}
        </section>"#,
        board = build_caller_board_html(&app.drawn_numbers),
    );

    format!(
        r#"<div class="draw-tab-grid">
            {caller_panel}
            {board_panel}
        </div>"#
    )
}

fn build_finished_html(app: &App) -> String {
    let winner_html = if let Some(w) = app.winner.as_ref() {
        let is_me = w.player_id == app.my_id;
        let heading = if is_me {
            "BINGO! Você venceu!"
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
            None,
        );

        let host_next_btn = if app.role == Role::Host {
            r#"<button id="btn-new-round" class="btn btn-primary btn-lg">Nova Rodada</button>"#
        } else {
            ""
        };

        format!(
            r#"<section class="panel-card winner-showcase">
                {trophy}
                <div class="winner-badge">BINGO CONFIRMADO</div>
                <h2>{heading}</h2>
                <p class="winner-details">
                    <strong>{name}</strong> • <strong>{pattern}</strong> ({count} bolas)
                </p>
                <div class="winner-actions">
                    {host_next_btn}
                </div>
                <div class="winner-card-wrap">
                    {card_mini}
                </div>
            </section>"#,
            trophy = scene_mode(app).map(scene::slot_html).unwrap_or_default(),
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
    fresh_mark: Option<usize>,
) -> String {
    let win_opt = card.check_win(drawn_numbers, mode);
    let winning_indices: Vec<usize> = win_opt
        .as_ref()
        .map(|w| w.winning_indices.clone())
        .unwrap_or_default();

    let serial: u32 = card
        .numbers
        .iter()
        .enumerate()
        .map(|(i, &n)| (i as u32 + 1) * (n as u32 + 11))
        .sum::<u32>()
        % 9000
        + 1000;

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
        if is_marked && fresh_mark == Some(idx) {
            classes.push("chip-drop");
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
            r#"<span class="free-star">★</span><span class="free-text">BINGO</span>"#.to_string()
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
        GamePhase::Lobby => format!(
            r#"<div class="paper-footer-lobby">
                <span class="paper-serial">CARTELA Nº {serial}</span>
                <button id="btn-regen-card" class="btn btn-soft btn-sm" title="Gerar nova cartela">
                    {ic}
                    <span>Trocar Cartela</span>
                </button>
            </div>"#,
            ic = icon_shuffle(),
        ),
        GamePhase::Playing => {
            let marked = card.marked_count();
            let rem = card.remaining_to_win(drawn_numbers, mode);
            let rem_text = if rem == 0 {
                "Pronta!".to_string()
            } else if rem == 1 {
                "Falta 1!".to_string()
            } else {
                format!("Faltam {}", rem)
            };
            let ready_cls = if win_opt.is_some() {
                "btn-bingo-ready"
            } else {
                "btn-bingo-idle"
            };
            format!(
                r#"<div class="card-footer-playing">
                    <div class="card-progress-meta">
                        <span class="paper-serial">Nº {serial} • <strong>{marked}/25</strong></span>
                        <span class="rem-badge">{rem_text}</span>
                    </div>
                    <button id="btn-claim-bingo" class="btn {ready_cls} btn-xl btn-full">
                        BINGO!
                    </button>
                </div>"#
            )
        }
        GamePhase::Finished => format!(
            r#"<div class="paper-footer-lobby"><span class="paper-serial">CARTELA Nº {serial}</span></div>"#
        ),
    };

    format!(
        r#"<section class="bingo-paper-card" id="bingo-paper">
            <div class="paper-card-top">
                <span class="paper-brand">BINGO • {mode_label}</span>
                <span class="paper-serial-badge">#{serial}</span>
            </div>
            <div class="bingo-board paper-grid-frame" id="bingo-card-grid">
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

fn build_players_panel(
    players: &[crate::protocol::PlayerSummary],
    my_id: &str,
    phase: GamePhase,
) -> String {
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

        let ping = match p.ping_ms {
            Some(ms) if p.connected => {
                let cls = if ms < 150 { "ping-good" } else if ms < 400 { "ping-fair" } else { "ping-slow" };
                format!(r#"<span class="player-ping {cls}" title="Latência">{ms} ms</span>"#)
            }
            _ if !p.connected => {
                r#"<span class="player-ping ping-off">offline</span>"#.to_string()
            }
            _ => String::new(),
        };

        rows.push_str(&format!(
            r#"<li class="player-row">
                <div class="player-avatar">{initial}<span class="avatar-dot {status_dot}"></span></div>
                <div class="player-info">
                    <div class="player-name-line">
                        <strong>{name}{me_tag}</strong>
                        {host_tag}
                    </div>
                    {ping}
                </div>
                {progress}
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
    add_listener(doc, "btn-home-tab-join", "click", |_| {
        with_app(|app| app.set_home_tab(HomeTab::Join));
    });
    add_listener(doc, "btn-home-tab-create", "click", |_| {
        with_app(|app| app.set_home_tab(HomeTab::Create));
    });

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

    add_listener(doc, "btn-resume-host-room", "click", |_| {
        with_app(|app| app.resume_host_room());
    });

    add_listener(doc, "btn-discard-host-room", "click", |_| {
        with_app(|app| app.discard_resumable_host());
    });

    bind_swipe_area(doc, "home-swipe-area", true);
}

#[derive(Default)]
struct SwipeTracker {
    active: bool,
    horizontal_locked: bool,
    start_x: f64,
    start_y: f64,
    last_x: f64,
    last_y: f64,
}

thread_local! {
    static SWIPE_TRACKER: RefCell<SwipeTracker> = RefCell::new(SwipeTracker::default());
}

fn reset_swipe_transform(doc: &Document, id: &str) {
    if let Some(el) = doc.get_element_by_id(id) {
        if let Ok(html) = el.dyn_into::<HtmlElement>() {
            let style = html.style();
            let _ = style.set_property("transition", "transform 0.18s ease, opacity 0.18s ease");
            let _ = style.remove_property("transform");
            let _ = style.remove_property("opacity");
        }
    }
}

fn should_ignore_swipe_target(target: Option<web_sys::EventTarget>) -> bool {
    let Some(target) = target else {
        return false;
    };
    let Ok(el) = target.dyn_into::<Element>() else {
        return false;
    };
    // Arrastar sobre a cena gira a câmera, não troca de aba.
    if el.closest("#scene-slot").ok().flatten().is_some() {
        return true;
    }
    let tag = el.tag_name();
    tag == "INPUT" || tag == "SELECT" || tag == "TEXTAREA"
}

fn is_home_mobile_viewport() -> bool {
    web_sys::window()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .map(|w| w <= 760.0)
        .unwrap_or(false)
}

fn swipe_begin(x: f64, y: f64) {
    SWIPE_TRACKER.with(|s| {
        let mut st = s.borrow_mut();
        st.active = true;
        st.horizontal_locked = false;
        st.start_x = x;
        st.start_y = y;
        st.last_x = x;
        st.last_y = y;
    });
}

fn swipe_update(element_id: &'static str, x: f64, y: f64) {
    let drag_dx = SWIPE_TRACKER.with(|s| {
        let mut st = s.borrow_mut();
        if !st.active {
            return None;
        }
        st.last_x = x;
        st.last_y = y;
        let dx = x - st.start_x;
        let dy = y - st.start_y;
        if !st.horizontal_locked {
            if dy.abs() > 14.0 && dy.abs() >= dx.abs() {
                st.active = false;
                return None;
            }
            if dx.abs() > 14.0 && dx.abs() > dy.abs() * 1.2 {
                st.horizontal_locked = true;
            }
        }
        if st.horizontal_locked {
            Some(dx)
        } else {
            None
        }
    });

    if let Some(dx) = drag_dx {
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            if let Some(el) = doc.get_element_by_id(element_id) {
                if let Ok(html) = el.dyn_into::<HtmlElement>() {
                    let style = html.style();
                    let offset = (dx * 0.35).clamp(-90.0, 90.0);
                    let opacity = 1.0 - (dx.abs() / 480.0).min(0.22);
                    let _ = style.set_property("transition", "none");
                    let _ = style.set_property("transform", &format!("translateX({:.1}px)", offset));
                    let _ = style.set_property("opacity", &format!("{:.2}", opacity));
                }
            }
        }
    }
}

fn swipe_finish(element_id: &'static str, is_home: bool) {
    let swipe_delta = SWIPE_TRACKER.with(|s| {
        let mut st = s.borrow_mut();
        let was_active = st.active;
        let locked = st.horizontal_locked;
        let dx = st.last_x - st.start_x;
        let dy = st.last_y - st.start_y;
        st.active = false;
        st.horizontal_locked = false;
        if was_active && locked && dx.abs() >= 48.0 && dx.abs() > dy.abs() * 1.2 {
            if dx < 0.0 {
                Some(1)
            } else {
                Some(-1)
            }
        } else {
            None
        }
    });

    if let Some(delta) = swipe_delta {
        with_app(|app| {
            if is_home {
                app.swipe_home_tab(delta);
            } else {
                app.swipe_room_tab(delta);
            }
        });
    } else if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        reset_swipe_transform(&doc, element_id);
    }
}

fn swipe_cancel(element_id: &'static str) {
    SWIPE_TRACKER.with(|s| {
        let mut st = s.borrow_mut();
        st.active = false;
        st.horizontal_locked = false;
    });
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        reset_swipe_transform(&doc, element_id);
    }
}

fn bind_swipe_area(doc: &Document, element_id: &'static str, is_home: bool) {
    // Mobile TouchEvent handlers
    add_listener(doc, element_id, "touchstart", move |e| {
        if is_home && !is_home_mobile_viewport() {
            return;
        }
        let Ok(te) = e.dyn_into::<TouchEvent>() else {
            return;
        };
        if te.touches().length() != 1 || should_ignore_swipe_target(te.target()) {
            SWIPE_TRACKER.with(|s| s.borrow_mut().active = false);
            return;
        }
        if let Some(touch) = te.touches().get(0) {
            swipe_begin(touch.client_x() as f64, touch.client_y() as f64);
        }
    });

    add_listener(doc, element_id, "touchmove", move |e| {
        let Ok(te) = e.dyn_into::<TouchEvent>() else {
            return;
        };
        if let Some(touch) = te.touches().get(0) {
            swipe_update(element_id, touch.client_x() as f64, touch.client_y() as f64);
        }
    });

    add_listener(doc, element_id, "touchend", move |_| {
        swipe_finish(element_id, is_home);
    });

    add_listener(doc, element_id, "touchcancel", move |_| {
        swipe_cancel(element_id);
    });

    // PointerEvent fallback for mouse / stylus drag (ignores touch to avoid double-handling)
    add_listener(doc, element_id, "pointerdown", move |e| {
        if is_home && !is_home_mobile_viewport() {
            return;
        }
        let Ok(pe) = e.dyn_into::<PointerEvent>() else {
            return;
        };
        if pe.pointer_type() == "touch" || pe.button() != 0 || should_ignore_swipe_target(pe.target())
        {
            return;
        }
        swipe_begin(pe.client_x() as f64, pe.client_y() as f64);
    });

    add_listener(doc, element_id, "pointermove", move |e| {
        let Ok(pe) = e.dyn_into::<PointerEvent>() else {
            return;
        };
        if pe.pointer_type() == "touch" {
            return;
        }
        swipe_update(element_id, pe.client_x() as f64, pe.client_y() as f64);
    });

    add_listener(doc, element_id, "pointerup", move |e| {
        let Ok(pe) = e.dyn_into::<PointerEvent>() else {
            return;
        };
        if pe.pointer_type() == "touch" {
            return;
        }
        swipe_finish(element_id, is_home);
    });

    add_listener(doc, element_id, "pointercancel", move |e| {
        let Ok(pe) = e.dyn_into::<PointerEvent>() else {
            return;
        };
        if pe.pointer_type() == "touch" {
            return;
        }
        swipe_cancel(element_id);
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
    if phase != GamePhase::Finished {
        bind_swipe_area(doc, "room-swipe-area", false);
    }
    add_listener(doc, "btn-leave-room", "click", |_| {
        with_app(|app| app.leave_room());
    });

    add_listener(doc, "btn-copy-link", "click", |_| {
        with_app_ref(|app| app.share_invite());
    });

    add_listener(doc, "btn-share-invite", "click", |_| {
        with_app_ref(|app| app.share_invite());
    });

    add_listener(doc, "btn-copy-code", "click", |_| {
        with_app_ref(|app| {
            let code = app.room_code.clone();
            let body = format!("Código {code} copiado.");
            app.copy_to_clipboard(code, "Código copiado!", body);
        });
    });

    add_listener(doc, "btn-toggle-mute", "click", |_| {
        with_app(|app| {
            app.muted = !app.muted;
        });
        render_now();
    });

    add_listener(doc, "btn-enable-notif", "click", |_| {
        with_app(|app| app.prompt_notifications());
    });

    add_listener(doc, "btn-allow-notif", "click", |_| {
        with_app(|app| app.prompt_notifications());
    });

    add_listener(doc, "btn-dismiss-notif", "click", |_| {
        with_app(|app| app.dismiss_notif_prompt());
    });

    add_listener(doc, "btn-manual-reconnect", "click", |_| {
        with_app(|app| app.manual_reconnect());
    });

    add_listener(doc, "btn-tab-draw", "click", |_| {
        with_app(|app| app.set_room_tab(RoomTab::Draw));
    });

    add_listener(doc, "btn-tab-card", "click", |_| {
        with_app(|app| app.set_room_tab(RoomTab::Card));
    });

    add_listener(doc, "btn-tab-players", "click", |_| {
        with_app(|app| app.set_room_tab(RoomTab::Players));
    });

    add_listener(doc, "btn-jump-card", "click", |_| {
        with_app(|app| app.set_room_tab(RoomTab::Card));
    });

    add_listener(doc, "btn-go-start", "click", |_| {
        with_app(|app| app.set_room_tab(RoomTab::Draw));
    });

    add_listener(doc, "btn-lobby-mode-line", "click", |_| {
        with_app(|app| app.set_host_mode(BingoMode::LineOrDiagonal));
    });

    add_listener(doc, "btn-lobby-mode-full", "click", |_| {
        with_app(|app| app.set_host_mode(BingoMode::FullCard));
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

    add_listener(doc, "btn-claim-bingo", "click", |_| {
        with_app(|app| app.claim_bingo());
    });

    add_listener(doc, "btn-new-round", "click", |_| {
        with_app(|app| app.start_new_round());
    });

    // Com mouse, a cartela inclina na direção do ponteiro. As variáveis ficam no #app-root,
    // que sobrevive aos re-renders, para a inclinação não saltar a cada marcação.
    for evt in ["pointermove", "pointerleave"] {
        add_listener(doc, "bingo-paper", evt, move |e| {
            let Ok(pe) = e.dyn_into::<PointerEvent>() else {
                return;
            };
            if pe.pointer_type() != "mouse" {
                return;
            }
            let Some(el) = pe.current_target().and_then(|t| t.dyn_into::<HtmlElement>().ok()) else {
                return;
            };
            let (mut rx, mut ry) = (0.0, 0.0);
            if evt == "pointermove" {
                let rect = el.get_bounding_client_rect();
                let fx = (pe.client_x() as f64 - rect.left()) / rect.width().max(1.0) - 0.5;
                let fy = (pe.client_y() as f64 - rect.top()) / rect.height().max(1.0) - 0.5;
                (rx, ry) = (-fy.clamp(-0.5, 0.5) * 7.0, fx.clamp(-0.5, 0.5) * 9.0);
            }
            let root = el.closest("#app-root").ok().flatten();
            if let Some(root) = root.and_then(|r| r.dyn_into::<HtmlElement>().ok()) {
                let _ = root.style().set_property("--tilt-x", &format!("{rx:.2}deg"));
                let _ = root.style().set_property("--tilt-y", &format!("{ry:.2}deg"));
            }
        });
    }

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
