use std::cell::{Cell, RefCell};
use std::rc::Rc;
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
use crate::marker::Marker;
use crate::protocol::PlayerSummary;

fn consume_slide_class(app: &App) -> &'static str {
    match app.pending_slide.take() {
        Some(SlideDir::FromRight) => "slide-from-right",
        Some(SlideDir::FromLeft) => "slide-from-left",
        None => "",
    }
}

thread_local! {
    static UI_CLOSURES: RefCell<Vec<Closure<dyn FnMut(Event)>>> = RefCell::new(Vec::new());
    static LAST_SCREEN: RefCell<String> = const { RefCell::new(String::new()) };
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

/// Dentro de uma sala, puxar a página para baixo no topo não recarrega: sairia da partida.
/// O CSS (`overscroll-behavior`) já pede isso, mas nem todo navegador embutido em aplicativo
/// obedece, então o gesto também é barrado aqui. O resto da rolagem segue normal.
pub fn install_pull_guard() {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let start: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
    let finger = |e: &Event| {
        let touches = e.dyn_ref::<web_sys::TouchEvent>()?.touches();
        let touch = touches.get(0).filter(|_| touches.length() == 1)?;
        Some((touch.client_x() as f64, touch.client_y() as f64))
    };
    let active = web_sys::AddEventListenerOptions::new();
    active.set_passive(false);

    let from = start.clone();
    let on_start = Closure::wrap(Box::new(move |e: Event| from.set(finger(&e))) as Box<dyn FnMut(Event)>);
    let _ = doc.add_event_listener_with_callback("touchstart", on_start.as_ref().unchecked_ref());
    on_start.forget();

    let on_move = Closure::wrap(Box::new(move |e: Event| {
        let (Some((x0, y0)), Some((x, y))) = (start.get(), finger(&e)) else {
            return;
        };
        let pulling_down = y > y0 && y - y0 > (x - x0).abs();
        if !pulling_down || !e.cancelable() || !with_app_ref(|a| a.view == AppView::Room).unwrap_or(false) {
            return;
        }
        // Se a página ou uma lista sob o dedo ainda tem o que rolar para cima, deixa rolar.
        let page_top = web_sys::window().and_then(|w| w.scroll_y().ok()).unwrap_or(0.0) <= 0.0;
        let mut el = e.target().and_then(|t| t.dyn_into::<Element>().ok());
        while let Some(node) = el {
            if node.scroll_top() > 0 {
                return;
            }
            el = node.parent_element();
        }
        if page_top {
            e.prevent_default();
        }
    }) as Box<dyn FnMut(Event)>);
    let _ = doc.add_event_listener_with_callback_and_add_event_listener_options(
        "touchmove",
        on_move.as_ref().unchecked_ref(),
        &active,
    );
    on_move.forget();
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

    let (html, view, phase, has_card, screen) = with_app_ref(|app| {
        let animate_ball = should_animate_ball_reveal(app);
        let html = match app.view {
            AppView::Home => build_home_html(app),
            AppView::Room => build_room_html(app, animate_ball),
        };
        let screen = format!("{:?}{:?}{:?}", app.view, app.phase, app.current_tab());
        (html, app.view, app.phase, app.my_card.is_some(), screen)
    })
    .unwrap_or_default();

    let focus = focused_control(&doc);
    root.set_inner_html(&html);
    // Tela nova começa do topo: herdar a rolagem da anterior cortava o começo dela.
    if LAST_SCREEN.replace(screen.clone()) != screen {
        window.scroll_to_with_x_and_y(0.0, 0.0);
    }
    if let Some(el) = focus.and_then(|sel| doc.query_selector(&sel).ok().flatten()) {
        if let Ok(el) = el.dyn_into::<HtmlElement>() {
            let _ = el.focus();
        }
    }

    match view {
        AppView::Home => bind_home_events(&doc),
        AppView::Room => bind_room_events(&doc, phase, has_card),
    }

    with_app_ref(|app| {
        render_toasts(app);
        attach_scene(app);
        attach_marks(app);
        scene::rack::attach(&app.drawn_numbers);
    });
}

/// Seletor do botão ou casa da cartela em foco. Cada render recria o HTML, e sem isto
/// quem joga pelo teclado voltaria ao começo da página a cada marcação.
fn focused_control(doc: &Document) -> Option<String> {
    let el = doc.active_element()?;
    if let Some(idx) = el.get_attribute("data-cell-idx") {
        return Some(format!(r#"[data-cell-idx="{idx}"]"#));
    }
    (el.tag_name() == "BUTTON" && !el.id().is_empty()).then(|| format!("#{}", el.id()))
}

/// Qual cena 3D a tela atual mostra. `None` quando não há cena nela.
fn scene_mode(app: &App) -> Option<scene::Mode> {
    let mode = match (app.view, app.phase, app.current_tab()) {
        (AppView::Home, _, _) => scene::Mode::Home,
        (_, GamePhase::Finished, _) => scene::Mode::Winner,
        (_, GamePhase::Playing, RoomTab::Draw) => scene::Mode::Globe,
        (_, GamePhase::Playing, _) if platform::is_wide() => scene::Mode::Globe,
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
        stops_in: ((app.globe_stops_at - js_sys::Date::now()) / 1000.0).max(0.0) as f32,
        on_rail: app
            .rail_ball
            .filter(|_| app.is_rolling)
            .map(|(num, since)| (num, ((js_sys::Date::now() - since) / 1000.0).max(0.0) as f32)),
        winning,
    });
}

/// Põe as peças 3D sobre a cartela que está na tela, se houver uma.
fn attach_marks(app: &App) {
    let stamped = app.fresh_mark.take();
    let finished = app.winner.as_ref().filter(|_| app.phase == GamePhase::Finished);
    let Some(card) = finished.map(|w| &w.card).or(app.my_card.as_ref()) else {
        return;
    };
    if !scene::marks::available() {
        return;
    }
    scene::marks::attach(
        scene::marks::MarksInput {
            marker: app.marker,
            numbers: card.numbers,
            marked: card.marked,
            winning: card
                .check_win(&app.drawn_numbers, app.mode)
                .map(|w| w.winning_indices)
                .unwrap_or_default(),
        },
        stamped,
    );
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
                <span class="mode-option-title">Cartela cheia</span>
                <span class="mode-option-sub">Todos os 25 números</span>
            </button>
        </div>"#
    )
}

/// Varal de bandeirinhas de festa junina, nas cores das cinco letras.
fn build_bunting() -> String {
    const COLORS: [&str; 5] = ["#2f6fe0", "#ea4a3a", "#f5b324", "#21a06f", "#1d93a5"];
    const SPAN: f64 = 300.0;
    const FLAGS: usize = 8;
    let (mut cords, mut flags) = (String::new(), String::new());
    for span in 0..8 {
        let x0 = span as f64 * SPAN;
        cords.push_str(&format!("M{x0} 6q{} 56 {SPAN} 0", SPAN / 2.0));
        for i in 0..FLAGS {
            let t = (i as f64 + 0.5) / FLAGS as f64;
            let x = x0 + t * SPAN;
            let y = 6.0 + 2.0 * t * (1.0 - t) * 56.0;
            let angle = (112.0 * (1.0 - 2.0 * t) / SPAN).atan().to_degrees();
            let color = COLORS[(span * FLAGS + i) % COLORS.len()];
            flags.push_str(&format!(
                r#"<path transform="translate({x:.1} {y:.1}) rotate({angle:.1})" d="M-12 0h24v31l-12-10-12 10z" fill="{color}"/>"#
            ));
        }
    }
    format!(
        r##"<svg class="bunting" viewBox="0 0 2400 72" preserveAspectRatio="xMidYMin slice" aria-hidden="true">{flags}<path d="{cords}" fill="none" stroke="#f3e3bd" stroke-width="2"/></svg>"##
    )
}

fn build_home_html(app: &App) -> String {
    let name_esc = escape_html(&app.my_name);
    let code_esc = escape_html(&app.join_code_input);
    let has_invite = !app.join_code_input.trim().is_empty();

    let invite_banner = if has_invite {
        format!(
            r#"<div class="invite-banner">
                <span>Convite para a sala <strong>{}</strong></span>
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
        "Criar sala"
    };
    let connecting_label_join = if app.connecting && app.role == Role::Player {
        "Conectando..."
    } else {
        "Entrar na sala"
    };
    let disabled_attr = if app.connecting { "disabled" } else { "" };

    let tab_join_active = if app.home_tab == HomeTab::Join { "active" } else { "" };
    let tab_create_active = if app.home_tab == HomeTab::Create { "active" } else { "" };
    let join_mobile_cls = if app.home_tab == HomeTab::Join { "mobile-show" } else { "mobile-hide" };
    let create_mobile_cls = if app.home_tab == HomeTab::Create { "mobile-show" } else { "mobile-hide" };
    let slide_cls = consume_slide_class(app);

    let resume_banner = match app.resumable_host.as_ref() {
        Some(saved) => format!(
            r#"<div class="resume-banner">
                <div class="resume-info">
                    <span class="role-tag role-tag-host">Sua sala</span>
                    <div>
                        <strong>Sala {code}</strong>
                        <span class="resume-meta">{count}/75 bolas • {name}</span>
                    </div>
                </div>
                <div class="resume-actions">
                    <button id="btn-resume-host-room" class="btn btn-primary btn-sm" {disabled_attr}>Voltar para a sala</button>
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
                <span class="pball ball-b">B</span>
                <span class="pball ball-i">I</span>
                <span class="pball ball-n">N</span>
                <span class="pball ball-g">G</span>
                <span class="pball ball-o">O</span>
            </div>"#
            .to_string(),
    };

    format!(
        r#"{bunting}
        <div class="page-shell home-shell">
            <header class="hero-header">
                <div class="brand-lockup">
                    {brand_balls}
                    <h1>Bingo ao Vivo</h1>
                </div>
                <p class="hero-subtitle">
                    Abra a sala, mande o convite e gire o globo. Cada um joga com a cartela no próprio celular.
                </p>
            </header>

            {resume_banner}
            {invite_banner}
            {error_banner}

            <div class="mobile-home-tabs" role="tablist">
                <button id="btn-home-tab-join" class="home-tab-btn {tab_join_active}" role="tab">Entrar na sala</button>
                <button id="btn-home-tab-create" class="home-tab-btn {tab_create_active}" role="tab">Criar sala</button>
            </div>

            <main id="home-swipe-area" class="home-grid {invite_grid_cls} {slide_cls}">
                <section class="panel-card player-entry-card {join_highlight} {join_mobile_cls}" aria-labelledby="join-title">
                    <div class="panel-head">
                        <h2 id="join-title">Entrar em uma sala</h2>
                        <p>Peça o código a quem está sorteando.</p>
                    </div>

                    <div class="form-stack">
                        <label class="field-group" for="input-join-name">
                            <span>Seu nome</span>
                            <input id="input-join-name" type="text" maxlength="24" placeholder="Ex: Carlos" value="{name_esc}" autocomplete="name" />
                        </label>

                        <label class="field-group" for="input-room-code">
                            <span>Código da sala</span>
                            <input id="input-room-code" class="code-input" type="text" maxlength="10" placeholder="7K9M2P" value="{code_esc}" autocomplete="off" />
                        </label>

                        <button id="btn-join-room" class="btn btn-primary btn-lg" {disabled_attr}>
                            {connecting_label_join}
                        </button>
                    </div>
                </section>

                <section class="panel-card host-entry-card {create_mobile_cls}" aria-labelledby="create-title">
                    <div class="panel-head">
                        <h2 id="create-title">Criar uma sala</h2>
                        <p>Você comanda o globo e chama a turma.</p>
                    </div>

                    <div class="form-stack">
                        <label class="field-group" for="input-create-name">
                            <span>Seu nome</span>
                            <input id="input-create-name" type="text" maxlength="24" placeholder="Ex: Ana Paula" value="{name_esc}" autocomplete="name" />
                        </label>

                        <button id="btn-create-room" class="btn btn-primary btn-lg" {disabled_attr}>
                            {connecting_label_create}
                        </button>
                    </div>
                </section>
            </main>

            <footer class="home-footer">
                <span>Sem cadastro. Funciona direto no navegador.</span>
            </footer>
        </div>"#,
        bunting = build_bunting(),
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
                <h3>Chame a turma</h3>
                <p>Aponte a câmera ou digite o código</p>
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

    let wide = platform::is_wide();
    let tab = app.current_tab();
    let (layout_cls, body) = if app.phase == GamePhase::Finished {
        ("is-finished", build_finished_html(app))
    } else if wide {
        ("is-table", build_table_html(app, animate_ball))
    } else {
        let content = match tab {
            RoomTab::Card => build_card_tab_html(app),
            RoomTab::Draw => build_draw_tab_html(app, animate_ball),
            RoomTab::Players => format!(
                r#"<div class="players-tab">{}{}</div>"#,
                build_invite_panel(app),
                build_players_panel(app),
            ),
        };
        let slide = consume_slide_class(app);
        let html = format!(
            r#"{rail}
            {tabs}
            <div id="room-swipe-area" class="room-tab-stage {slide}">
                {content}
            </div>"#,
            rail = build_live_ball_rail(app, animate_ball),
            tabs = build_room_tabs_html(app),
        );
        // A faixa da bola da vez não existe na aba do globo: vindo de lá, entra junto com a aba.
        let rail_enters = !slide.is_empty()
            && web_sys::window()
                .and_then(|w| w.document())
                .is_some_and(|d| d.get_element_by_id("ball-rail").is_none());
        let cls = match (tab == RoomTab::Card && app.my_card.is_some(), rail_enters) {
            (true, true) => "is-tabbed is-card-fit rail-enter",
            (true, false) => "is-tabbed is-card-fit",
            (false, true) => "is-tabbed rail-enter",
            (false, false) => "is-tabbed",
        };
        (cls, html)
    };

    let reconnect_banner = build_reconnect_banner(app);

    format!(
        r#"<div class="page-shell room-shell {layout_cls}">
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
            {body}
        </div>"#,
        code = escape_html(&app.room_code),
        copy_ic = icon_copy(),
        link_ic = icon_link(),
        exit_ic = icon_exit(),
    )
}

fn build_live_ball_rail(app: &App, animate_ball: bool) -> String {
    if app.phase != GamePhase::Playing || app.current_tab() == RoomTab::Draw {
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
            let jump_btn = if on_card {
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
                            <span class="ball-num">{num}</span>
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

/// Barra com a bola atual em 3D e as quatro anteriores. O texto repete o número
/// para leitores de tela e para quem só bate o olho.
fn build_scene_rail(app: &App, mode: scene::Mode, recent_slots: &str, animate_ball: bool) -> String {
    let current = app.current_number.filter(|_| !app.is_rolling);
    let on_card = current
        .zip(app.my_card.as_ref())
        .is_some_and(|(n, c)| c.contains_number(n));
    let (caption, sub) = match current {
        Some(n) if on_card => (format!("{} {}", letter_for(n), n), "Você tem!"),
        Some(n) if app.my_card.is_some() => (format!("{} {}", letter_for(n), n), "Não tem"),
        Some(n) => (format!("{} {}", letter_for(n), n), ""),
        None if app.rail_ball.is_some() && app.is_rolling => ("No trilho".to_string(), "Qual será?"),
        None if app.is_rolling => ("Girando".to_string(), "Lá vem bola"),
        None => ("Tudo pronto".to_string(), "Falta a 1ª bola"),
    };
    format!(
        r#"<div id="ball-rail" class="ball-rail {hit_cls} {rolling_cls}" data-seq="{seq}">
            {slot}
            <div class="rail-caption" aria-live="polite"><strong>{caption}</strong><span>{sub}</span></div>
            <div class="rail-history-track {shift_cls}">{recent_slots}</div>
            <span class="rail-count">{count}/75</span>
        </div>"#,
        hit_cls = if on_card { "rail-ball-hit" } else { "" },
        rolling_cls = if app.is_rolling { "ball-rail-rolling" } else { "" },
        seq = app.last_draw_alert.as_ref().map(|a| a.seq).unwrap_or(0),
        slot = scene::slot_html(mode),
        shift_cls = if animate_ball { "rail-track-shift" } else { "" },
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
                r#"<span class="rail-slot-ball pball {cls}" title="{letter} {num}">{num}</span>"#
            ));
        } else {
            out.push_str(r#"<span class="rail-slot-empty" aria-hidden="true"></span>"#);
        }
    }
    out
}

fn build_room_tabs_html(app: &App) -> String {
    let current = app.current_tab();
    let playing = app.phase == GamePhase::Playing;
    let mut buttons = String::new();
    for &tab in app.room_tabs() {
        let (id, icon, label) = match tab {
            RoomTab::Draw if !playing => ("btn-tab-draw", icon_globe(), "Partida"),
            RoomTab::Draw => ("btn-tab-draw", icon_globe(), "Globo"),
            RoomTab::Card => ("btn-tab-card", icon_card(), "Cartela"),
            RoomTab::Players => ("btn-tab-players", icon_users(), "Sala"),
        };
        let pill = match tab {
            RoomTab::Draw if playing => format!(
                r#"<span class="tab-pill">{}/75</span>"#,
                app.drawn_numbers.len()
            ),
            RoomTab::Card if app.unseen_card_hit => {
                r#"<span class="tab-dot-alert" role="img" aria-label="Saiu um número da sua cartela"></span>"#
                    .to_string()
            }
            RoomTab::Players => format!(r#"<span class="tab-pill">{}</span>"#, app.players.len()),
            _ => String::new(),
        };
        let active = tab == current;
        buttons.push_str(&format!(
            r#"<button id="{id}" class="room-tab-btn {cls}" role="tab" aria-selected="{active}">{icon}<span>{label}</span>{pill}</button>"#,
            cls = if active { "active" } else { "" },
        ));
    }
    format!(r#"<nav class="room-tabs" role="tablist" aria-label="Seções da sala">{buttons}</nav>"#)
}

fn build_card_tab_html(app: &App) -> String {
    let Some(card) = app.my_card.as_ref() else {
        return String::new();
    };
    let lobby_bar = if app.phase == GamePhase::Lobby && app.role == Role::Host {
        r#"<div class="lobby-mini-bar">
            <span>Tudo certo com a cartela?</span>
            <button id="btn-go-start" class="btn btn-primary btn-xs">Ir para a partida</button>
        </div>"#
    } else {
        ""
    };
    format!("{lobby_bar}{}", build_card_station(app, card))
}

/// A cartela e, colado embaixo, o que se faz com ela. A altura se ajusta à tela para o
/// botão BINGO! nunca depender de rolagem.
fn build_card_station(app: &App, card: &BingoCard) -> String {
    let paper = build_card_paper(&CardView {
        card,
        drawn: &app.drawn_numbers,
        mode: app.mode,
        phase: app.phase,
        current: app.current_number,
        invalid: app.invalid_cell_idx,
        fresh: app.fresh_mark.get(),
        marker: app.marker,
    });
    let wait = build_wait_box(app);
    let dock = if app.phase == GamePhase::Lobby {
        build_lobby_dock(app)
    } else {
        build_playing_dock(app, card)
    };
    format!(
        r#"<div class="card-station">
            <div class="card-fit {dealing}">{paper}{wait}</div>
            {dock}
        </div>"#,
        dealing = if app.awaiting_card { "is-dealing" } else { "" },
    )
}

const LETTER_BALLS: &str = r#"<div class="letter-balls" aria-hidden="true"><span class="pball ball-b">B</span><span class="pball ball-i">I</span><span class="pball ball-n">N</span><span class="pball ball-g">G</span><span class="pball ball-o">O</span></div>"#;

/// Placa na frente da cartela de quem espera o dono da sala começar.
fn build_wait_box(app: &App) -> String {
    if app.phase != GamePhase::Lobby || app.role != Role::Player {
        return String::new();
    }
    let crowd = match app.players.len() {
        0 | 1 => String::new(),
        n => format!(" Já são {n} na sala."),
    };
    format!(
        r#"<div class="wait-veil"><div class="wait-box" role="status">
            {LETTER_BALLS}
            <strong>Aguardando o início do bingo</strong>
            <span>{host} já vai começar.{crowd}</span>
        </div></div>"#,
        host = escape_html(&app.host_name),
    )
}

/// Quanto dura a abertura da partida; o CSS reparte este tempo entre as três mensagens.
pub const OPENING_MS: i32 = 3000;

fn opening_layer() -> Option<Element> {
    web_sys::window()?.document()?.get_element_by_id("opening-layer")
}

pub fn show_opening(app: &App) {
    let Some(layer) = opening_layer() else { return };
    let (first, last) = match (app.role, app.my_card.is_some()) {
        (Role::Host, false) => ("Todo mundo pronto?", "Gire o globo!"),
        _ => ("Cartela na mão?", "Boa sorte!"),
    };
    let goal = match app.mode {
        BingoMode::LineOrDiagonal => "Vale linha, coluna ou diagonal",
        BingoMode::FullCard => "Vale a cartela cheia",
    };
    layer.set_inner_html(&format!(
        r#"<div class="opening">
            {LETTER_BALLS}
            <div class="opening-words"><b>{first}</b><b>Vamos começar!</b><b>{last}</b></div>
            <span class="opening-goal">{goal}</span>
        </div>"#
    ));
}

pub fn hide_opening() {
    if let Some(layer) = opening_layer() {
        layer.set_inner_html("");
    }
}

/// Um toque pula a abertura.
pub fn install_opening_skip() {
    let Some(layer) = opening_layer() else { return };
    let skip = Closure::wrap(Box::new(|_: Event| hide_opening()) as Box<dyn FnMut(Event)>);
    let _ = layer.add_event_listener_with_callback("click", skip.as_ref().unchecked_ref());
    skip.forget();
}

fn marker_sample(marker: Marker) -> String {
    format!(
        r#"<span class="mark-sample mk-{}" aria-hidden="true"><span class="mark"></span></span>"#,
        marker.key()
    )
}

fn build_lobby_dock(app: &App) -> String {
    let mut options = String::new();
    for m in Marker::ALL {
        let on = m == app.marker;
        options.push_str(&format!(
            r#"<button id="btn-marker-{key}" class="marker-option {cls}" role="radio" aria-checked="{on}">{sample}<span>{label}</span></button>"#,
            key = m.key(),
            cls = if on { "active" } else { "" },
            sample = marker_sample(m),
            label = m.label(),
        ));
    }
    format!(
        r#"<div class="card-dock dock-lobby">
            <div class="marker-picker" role="radiogroup" aria-label="Marcar com">{options}</div>
            <button id="btn-regen-card" class="btn btn-felt btn-full">{ic}<span>Trocar cartela</span></button>
        </div>"#,
        ic = icon_shuffle(),
    )
}

fn build_playing_dock(app: &App, card: &BingoCard) -> String {
    let (mode, drawn) = (app.mode, &app.drawn_numbers);
    let missing = card.remaining_to_win(drawn, mode);
    let one_away = card.one_away_cells(drawn, mode);
    let sending = app.pending_claim && missing == 0;
    let (status, status_cls) = match missing {
        0 if sending => ("Vai quando a conexão voltar".to_string(), "status-ready"),
        0 => ("Fechou! Grite BINGO!".to_string(), "status-ready"),
        1 => {
            let mut nums: Vec<String> =
                one_away.iter().map(|&i| card.numbers[i].to_string()).collect();
            nums.truncate(4);
            (format!("Pela boa! Falta {}", nums.join(" ou ")), "status-hot")
        }
        n => (format!("Faltam {n}"), ""),
    };
    let meter = match mode {
        BingoMode::LineOrDiagonal => (0..5)
            .map(|i| if i < 5 - missing.min(5) { r#"<i class="on"></i>"# } else { "<i></i>" })
            .collect::<String>(),
        BingoMode::FullCard => format!(
            r#"<b style="--p:{:.0}%"></b>"#,
            (24 - missing.min(24)) as f32 / 24.0 * 100.0
        ),
    };
    format!(
        r#"<div class="card-dock dock-playing">
            <div class="dock-meta">
                <span class="meter" aria-hidden="true">{meter}</span>
                <span class="rem-badge {status_cls}" role="status">{status}</span>
                <button id="btn-cycle-marker" class="marker-cycle" title="Trocar marcador" aria-label="Marcador: {marker}. Trocar">{sample}</button>
            </div>
            <button id="btn-claim-bingo" class="btn-bingo {ready_cls}" {disabled}>{label}</button>
        </div>"#,
        marker = app.marker.label(),
        sample = marker_sample(app.marker),
        ready_cls = if missing == 0 && !sending { "btn-bingo-ready" } else { "" },
        disabled = if missing == 0 && !sending { "" } else { "disabled" },
        label = if sending { "Enviando..." } else { "BINGO!" },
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

/// Telas largas: tudo na mesa ao mesmo tempo (globo, cartela, painel e jogadores).
fn build_table_html(app: &App, animate_ball: bool) -> String {
    let playing = app.phase == GamePhase::Playing;
    let (left, right) = if playing {
        (build_caller_panel(app, animate_ball), build_board_panel(app))
    } else if app.role == Role::Host {
        (build_lobby_controls(app), build_invite_panel(app))
    } else {
        (build_waiting_panel(app), build_invite_panel(app))
    };
    let players = build_players_panel(app);
    match app.my_card.as_ref() {
        Some(card) => format!(
            r#"<main class="table-grid">
                <div class="table-col">{left}</div>
                <div class="table-col table-card">{card}</div>
                <div class="table-col">{right}{players}</div>
            </main>"#,
            card = build_card_station(app, card),
        ),
        None => format!(
            r#"<main class="table-grid table-no-card">
                <div class="table-col">{left}</div>
                <div class="table-col">{right}</div>
                <div class="table-col">{players}</div>
            </main>"#
        ),
    }
}

fn build_lobby_controls(app: &App) -> String {
    let plays = app.my_card.is_some();
    let choice = |id: &str, label: &str, on: bool| {
        format!(
            r#"<button id="{id}" class="role-choice {cls}" role="radio" aria-checked="{on}">{label}</button>"#,
            cls = if on { "active" } else { "" },
        )
    };
    format!(
        r#"<section class="panel-card lobby-control-card">
            <h2>Como se ganha?</h2>
            <div class="lobby-actions-grid">
                {mode_picker}
                <div class="role-choices" role="radiogroup" aria-label="Você vai jogar também?">
                    {present}{play}
                </div>
                <button id="btn-start-game" class="btn btn-primary btn-xl btn-full">Começar partida</button>
            </div>
        </section>"#,
        mode_picker = build_mode_picker_html("btn-lobby-mode", app.mode),
        present = choice("btn-host-present", "Só apresentar", !plays),
        play = choice("btn-host-play", "Quero uma cartela", plays),
    )
}

/// O que o jogador vê à esquerda da cartela enquanto o dono não começa.
fn build_waiting_panel(app: &App) -> String {
    let goal = match app.mode {
        BingoMode::LineOrDiagonal => "Ganha quem fechar primeiro uma linha, coluna ou diagonal.",
        BingoMode::FullCard => "Ganha quem marcar a cartela inteira primeiro.",
    };
    format!(
        r#"<section class="panel-card waiting-panel">
            <h2>Como se ganha?</h2>
            <p>{goal}</p>
            <p>Saiu um número seu? Toque nele para marcar. Fechou? Aperte BINGO!</p>
        </section>"#,
    )
}

fn build_board_panel(app: &App) -> String {
    format!(
        r#"<section class="rack-panel">
            <h3>Já saíram</h3>
            {}
        </section>"#,
        build_rack_html(&app.drawn_numbers, app.current_number.filter(|_| !app.is_rolling)),
    )
}

fn build_draw_tab_html(app: &App, animate_ball: bool) -> String {
    if app.phase == GamePhase::Lobby {
        return format!(
            r#"<div class="draw-tab-grid">
                {controls}
                <div class="lobby-side">{invite}{players}</div>
            </div>"#,
            controls = build_lobby_controls(app),
            invite = build_invite_panel(app),
            players = build_players_panel(app),
        );
    }
    format!(
        r#"<div class="draw-tab-grid">{}{}</div>"#,
        build_caller_panel(app, animate_ball),
        build_board_panel(app),
    )
}

fn build_caller_panel(app: &App, animate_ball: bool) -> String {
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
                        <span class="hero-ball-number">{num}</span>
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
                Some(n) => format!("Bola {} {}", letter_for(n), n),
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
    let hit_card_btn = if !app.is_rolling && !platform::is_wide() {
        match (app.current_number, app.my_card.as_ref()) {
            (Some(num), Some(card)) if card.contains_number(num) => {
                r#"<button id="btn-jump-card" class="rail-hit-chip" title="Ir para a cartela">Você tem! Marcar</button>"#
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
            "Sortear bola"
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
                    <span class="auto-label">Sorteio automático</span>
                    <div class="segmented-group">
                        <button id="btn-auto-0" class="seg-btn {auto_0}">Não</button>
                        <button id="btn-auto-5" class="seg-btn {auto_5}">5s</button>
                        <button id="btn-auto-8" class="seg-btn {auto_8}">8s</button>
                    </div>
                </div>
            </div>"#
        )
    } else {
        String::new()
    };

    let label = match app.current_number.filter(|_| !app.is_rolling) {
        Some(n) => format!("Saiu {} {}", letter_for(n), n),
        None if app.rail_ball.is_some() && app.is_rolling => "Bola no trilho".to_string(),
        None if app.is_rolling => "Girando o globo".to_string(),
        None if is_host && scene_mode(app).is_some() => "Gire o globo para sortear".to_string(),
        None => "Globo carregado".to_string(),
    };
    format!(
        r#"<section class="caller-panel">
            <div class="caller-top">
                <strong class="caller-label">{label}</strong>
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
    )
}

fn build_finished_html(app: &App) -> String {
    let Some(w) = app.winner.as_ref() else {
        return build_players_panel(app);
    };
    let is_me = w.player_id == app.my_id;
    let heading = if is_me {
        "BINGO! Você ganhou!".to_string()
    } else {
        format!("BINGO de {}!", escape_html(&w.player_name))
    };
    let so_close = !is_me
        && app
            .my_card
            .as_ref()
            .is_some_and(|c| c.remaining_to_win(&app.drawn_numbers, app.mode) <= 1);
    let next = if app.role == Role::Host {
        r#"<button id="btn-new-round" class="btn btn-primary btn-xl">Nova rodada</button>"#.to_string()
    } else {
        format!(
            r#"<p class="winner-wait">{} vai abrir a próxima rodada</p>"#,
            escape_html(&app.host_name)
        )
    };
    let paper = build_card_paper(&CardView {
        card: &w.card,
        drawn: &app.drawn_numbers,
        mode: app.mode,
        phase: GamePhase::Finished,
        current: None,
        invalid: None,
        fresh: None,
        marker: app.marker,
    });
    format!(
        r#"{bunting}
        <main class="winner-showcase">
            <section class="winner-hero">
                {trophy}
                <h2>{heading}</h2>
                <p class="winner-details">{pattern} com {count} bolas{close}</p>
                {next}
            </section>
            <div class="winner-card-wrap">{paper}</div>
            <aside class="winner-side">{players}</aside>
        </main>"#,
        bunting = build_bunting(),
        trophy = scene_mode(app).map(scene::slot_html).unwrap_or_default(),
        pattern = escape_html(w.pattern_label.trim_end_matches('!')),
        count = app.drawn_numbers.len(),
        close = if so_close { ". Você estava pela boa!" } else { "" },
        players = build_players_panel(app),
    )
}

struct CardView<'a> {
    card: &'a BingoCard,
    drawn: &'a [u8],
    mode: BingoMode,
    phase: GamePhase,
    current: Option<u8>,
    invalid: Option<usize>,
    fresh: Option<usize>,
    marker: Marker,
}

/// O número impresso na cartela; também escolhe a cor da tinta dela.
fn card_serial(card: &BingoCard) -> u32 {
    let sum: u32 = card
        .numbers
        .iter()
        .enumerate()
        .map(|(i, &n)| (i as u32 + 1) * (n as u32 + 11))
        .sum();
    sum % 9000 + 1000
}

fn build_card_paper(v: &CardView) -> String {
    let winning = v
        .card
        .check_win(v.drawn, v.mode)
        .map(|w| w.winning_indices)
        .unwrap_or_default();
    let one_away = if v.phase == GamePhase::Playing {
        v.card.one_away_cells(v.drawn, v.mode)
    } else {
        Vec::new()
    };
    let serial = card_serial(v.card);

    let mut cells = String::new();
    for (idx, &num) in v.card.numbers.iter().enumerate() {
        let is_free = idx == 12;
        let marked = v.card.marked[idx] && !is_free;
        let mut classes = vec!["bingo-cell"];
        for (on, cls) in [
            (is_free, "cell-free"),
            (marked, "cell-marked"),
            (marked && v.fresh == Some(idx), "mark-drop"),
            (!is_free && !marked && v.current == Some(num), "cell-called"),
            (one_away.contains(&idx), "cell-one-away"),
            (v.invalid == Some(idx), "cell-shake"),
            (winning.contains(&idx), "cell-winner"),
        ] {
            if on {
                classes.push(cls);
            }
        }
        let inner = if is_free {
            r#"<svg class="free-star" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 1.8l3.1 6.6 7.2.9-5.3 5 1.4 7.1L12 17.9l-6.4 3.5L7 14.3l-5.3-5 7.2-.9z"/></svg><span class="free-text">LIVRE</span>"#.to_string()
        } else if marked {
            // Cada marca cai um pouco torta, como na mão.
            let angle = (idx as i32 * 47 + num as i32 * 13) % 50 - 25;
            format!(r#"<span class="mark" style="--r:{angle}deg" aria-hidden="true"></span><span class="cell-num">{num}</span>"#)
        } else {
            format!(r#"<span class="cell-num">{num}</span>"#)
        };
        let attrs = if v.phase == GamePhase::Playing && !is_free {
            format!(r#"data-cell-idx="{idx}" role="button" tabindex="0" aria-pressed="{marked}""#)
        } else {
            String::new()
        };
        cells.push_str(&format!(r#"<div class="{}" {attrs}>{inner}</div>"#, classes.join(" ")));
    }

    let heads: String = ['B', 'I', 'N', 'G', 'O']
        .iter()
        .map(|&l| format!(r#"<span class="pball {}">{l}</span>"#, letter_color_class(l)))
        .collect();
    format!(
        r#"<section class="bingo-paper-card ink-{ink} mk-{marker} {pieces}" id="bingo-paper">
            <div class="paper-body"><div class="paper-sheet">
                <div class="paper-head" aria-hidden="true">{heads}</div>
                <div class="bingo-cells-grid" id="bingo-card-grid">{cells}</div>
                <div class="paper-foot">
                    <span>{mode}</span>
                    <span class="paper-serial-badge">Nº {serial}</span>
                </div>
            </div></div>
            <div id="marks-slot" class="marks-slot" aria-hidden="true"></div>
        </section>"#,
        ink = serial % 5,
        marker = v.marker.key(),
        pieces = if scene::marks::available() { "marks-3d" } else { "marks-css" },
        mode = v.mode.label(),
    )
}

/// Cor fixa por nome, para reconhecer as pessoas de relance.
fn avatar_class(name: &str) -> &'static str {
    let hash = name.chars().fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32));
    letter_color_class(['B', 'I', 'N', 'G', 'O'][hash as usize % 5])
}

fn player_status(p: &PlayerSummary, app: &App) -> (String, &'static str) {
    let won = app.phase == GamePhase::Finished
        && app.winner.as_ref().is_some_and(|w| w.player_id == p.id);
    if won {
        return ("Ganhou!".to_string(), "sub-hot");
    }
    if !p.connected {
        return ("Sem sinal".to_string(), "sub-off");
    }
    if !p.has_card {
        return ("Só apresenta".to_string(), "");
    }
    match (app.phase, p.remaining_to_win) {
        (GamePhase::Lobby, _) => ("Com cartela".to_string(), ""),
        (GamePhase::Playing, 0) => ("Fechou!".to_string(), "sub-hot"),
        (_, 0 | 1) => ("Pela boa!".to_string(), "sub-warm"),
        (_, n) => (format!("Faltam {n}"), ""),
    }
}

fn build_players_panel(app: &App) -> String {
    let mut players: Vec<&PlayerSummary> = app.players.iter().collect();
    if app.phase != GamePhase::Lobby {
        // Durante a partida a lista vira corrida: quem está mais perto aparece primeiro.
        players.sort_by_key(|p| (!p.has_card, p.remaining_to_win));
    }
    let mut rows = String::new();
    for p in players {
        let initial = p.name.chars().next().unwrap_or('?').to_uppercase().to_string();
        let (status, status_cls) = player_status(p, app);
        let mut notes: Vec<String> = Vec::new();
        if p.id == app.my_id {
            notes.push("você".to_string());
        }
        if p.is_host {
            notes.push("sorteia".to_string());
        }
        // A latência só interessa quando atrapalha.
        if let Some(ms) = p.ping_ms.filter(|&ms| p.connected && ms >= 150) {
            let cls = if ms < 400 { "ping-fair" } else { "ping-slow" };
            notes.push(format!(r#"<span class="{cls}">sinal lento ({ms} ms)</span>"#));
        }
        rows.push_str(&format!(
            r#"<li class="player-row {off}">
                <span class="player-avatar {color}" aria-hidden="true">{initial}</span>
                <span class="player-info"><strong>{name}</strong><small>{notes}</small></span>
                <span class="player-sub {status_cls}">{status}</span>
            </li>"#,
            off = if p.connected { "" } else { "is-offline" },
            color = avatar_class(&p.name),
            initial = escape_html(&initial),
            name = escape_html(&p.name),
            notes = notes.join(", "),
        ));
    }
    format!(
        r#"<section class="panel-card players-panel">
            <div class="card-panel-head"><h3>{title}</h3><span class="count-pill">{count}</span></div>
            <ul class="players-list">{rows}</ul>
        </section>"#,
        title = if app.phase == GamePhase::Playing { "Quem está mais perto" } else { "Na sala" },
        count = app.players.len(),
    )
}

/// Bandeja com um berço por número: duas fileiras encaixadas (8 + 7) para cada letra.
fn build_rack_html(drawn: &[u8], latest: Option<u8>) -> String {
    let well = |n: u8| {
        let state = match drawn.contains(&n) {
            true if latest == Some(n) => "well-full well-latest",
            true => "well-full",
            false => "",
        };
        format!(r#"<span id="well-{n}" class="well {state}"><b>{n}</b></span>"#)
    };
    let mut rows = String::new();
    for (i, letter) in ['B', 'I', 'N', 'G', 'O'].into_iter().enumerate() {
        let first = i as u8 * 15 + 1;
        rows.push_str(&format!(
            r#"<div class="rack-row {cls}"><span class="rack-letter">{letter}</span><div class="rack-line">{top}</div><div class="rack-line">{bottom}</div></div>"#,
            cls = letter_color_class(letter),
            top = (first..first + 8).map(well).collect::<String>(),
            bottom = (first + 8..first + 15).map(well).collect::<String>(),
        ));
    }
    format!(
        r#"<div class="ball-rack {balls}">{rows}<div id="rack-slot" class="marks-slot" aria-hidden="true"></div></div>"#,
        balls = if scene::rack::available() { "rack-3d" } else { "rack-css" },
    )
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
    // Arrastar sobre a cena gira o globo ou a câmera, não troca de aba.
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
    if phase != GamePhase::Finished && !platform::is_wide() {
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

    add_listener(doc, "btn-host-present", "click", |_| {
        with_app(|app| app.set_host_card(false));
    });
    add_listener(doc, "btn-host-play", "click", |_| {
        with_app(|app| app.set_host_card(true));
    });

    add_listener(doc, "btn-regen-card", "click", |_| {
        with_app(|app| app.regenerate_my_card());
    });

    for m in Marker::ALL {
        add_listener(doc, &format!("btn-marker-{}", m.key()), "click", move |_| {
            with_app(|app| app.set_marker(m));
        });
    }
    add_listener(doc, "btn-cycle-marker", "click", |_| {
        with_app(|app| app.set_marker(app.marker.next()));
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
                scene::marks::set_tilt(rx as f32, ry as f32);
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
