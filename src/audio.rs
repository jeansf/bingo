use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{
    AudioContext, CanvasRenderingContext2d, HtmlCanvasElement, Notification, NotificationOptions,
    NotificationPermission, OscillatorType,
};

thread_local! {
    static AUDIO_CTX: RefCell<Option<AudioContext>> = RefCell::new(None);
}

fn get_audio_ctx() -> Option<AudioContext> {
    AUDIO_CTX.with(|cell| {
        let mut opt = cell.borrow_mut();
        if opt.is_none() {
            if let Ok(ctx) = AudioContext::new() {
                *opt = Some(ctx);
            }
        }
        if let Some(ctx) = opt.as_ref() {
            let _ = ctx.resume();
        }
        opt.clone()
    })
}

fn play_tone(freq: f32, start_offset: f64, duration: f64, gain_peak: f32, osc_type: OscillatorType) {
    let Some(ctx) = get_audio_ctx() else {
        return;
    };
    let now = ctx.current_time() + start_offset;
    let Ok(osc) = ctx.create_oscillator() else {
        return;
    };
    let Ok(gain) = ctx.create_gain() else {
        return;
    };

    osc.set_type(osc_type);
    osc.frequency().set_value(freq);

    let gain_param = gain.gain();
    let _ = gain_param.set_value_at_time(0.0001, now);
    let _ = gain_param.exponential_ramp_to_value_at_time(gain_peak.max(0.001), now + 0.015);
    let _ = gain_param.exponential_ramp_to_value_at_time(0.0001, now + duration);

    let _ = osc.connect_with_audio_node(&gain);
    let _ = gain.connect_with_audio_node(&ctx.destination());

    let _ = osc.start_with_when(now);
    let _ = osc.stop_with_when(now + duration + 0.02);
}

pub fn play_draw_sound(muted: bool, on_my_card: bool) {
    if muted {
        return;
    }
    if on_my_card {
        // Bright ascending chime when drawn number is on the player's card
        play_tone(523.25, 0.0, 0.16, 0.14, OscillatorType::Triangle);
        play_tone(659.25, 0.08, 0.18, 0.15, OscillatorType::Triangle);
        play_tone(783.99, 0.16, 0.28, 0.16, OscillatorType::Sine);
    } else {
        // Gentle marimba ping
        play_tone(440.0, 0.0, 0.15, 0.10, OscillatorType::Sine);
        play_tone(554.37, 0.06, 0.16, 0.08, OscillatorType::Sine);
    }
}

pub fn play_tick_sound(muted: bool, progress: f32) {
    if muted {
        return;
    }
    let freq = 320.0 + progress.clamp(0.0, 1.0) * 180.0;
    play_tone(freq, 0.0, 0.045, 0.055, OscillatorType::Triangle);
}

/// Estalo curto da bola passando pelas emendas do trilho, cada vez mais grave.
pub fn play_rail_sound(muted: bool, progress: f32) {
    if muted {
        return;
    }
    let freq = 1250.0 - progress.clamp(0.0, 1.0) * 500.0;
    play_tone(freq, 0.0, 0.03, 0.03, OscillatorType::Triangle);
}

pub fn play_mark_sound(muted: bool, marked: bool) {
    if muted {
        return;
    }
    if marked {
        play_tone(587.33, 0.0, 0.09, 0.12, OscillatorType::Sine);
        play_tone(880.0, 0.04, 0.12, 0.10, OscillatorType::Triangle);
    } else {
        play_tone(330.0, 0.0, 0.08, 0.07, OscillatorType::Sine);
    }
}

/// Três chamadas subindo, uma para cada mensagem da abertura.
pub fn play_opening_sound(muted: bool) {
    if muted {
        return;
    }
    for (freq, at) in [(392.0, 0.05), (523.25, 0.95), (659.25, 1.95)] {
        play_tone(freq, at, 0.22, 0.13, OscillatorType::Triangle);
        play_tone(freq * 1.5, at + 0.07, 0.26, 0.09, OscillatorType::Sine);
    }
    play_tone(1046.5, 2.1, 0.4, 0.1, OscillatorType::Triangle);
}

pub fn play_invalid_sound(muted: bool) {
    if muted {
        return;
    }
    play_tone(185.0, 0.0, 0.14, 0.10, OscillatorType::Sawtooth);
    play_tone(155.0, 0.08, 0.16, 0.09, OscillatorType::Sawtooth);
}

pub fn play_bingo_fanfare(muted: bool) {
    if muted {
        return;
    }
    let notes = [
        (523.25, 0.0, 0.18),
        (659.25, 0.11, 0.18),
        (783.99, 0.22, 0.20),
        (1046.50, 0.34, 0.48),
        (783.99, 0.50, 0.16),
        (1046.50, 0.64, 0.55),
    ];
    for (freq, offset, dur) in notes {
        play_tone(freq, offset, dur, 0.16, OscillatorType::Triangle);
    }
}

pub fn is_notification_supported() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    js_sys::Reflect::has(&window, &JsValue::from_str("Notification")).unwrap_or(false)
}

pub fn notification_permission_state() -> &'static str {
    if !is_notification_supported() {
        return "unsupported";
    }
    match Notification::permission() {
        NotificationPermission::Granted => "granted",
        NotificationPermission::Denied => "denied",
        _ => "default",
    }
}

pub fn request_notification_permission_with<F: FnOnce(bool) + 'static>(on_done: F) {
    if !is_notification_supported() {
        on_done(false);
        return;
    }
    if let Ok(promise) = Notification::request_permission() {
        let mut opt = Some(on_done);
        let cb = Closure::wrap(Box::new(move |_val: JsValue| {
            if let Some(f) = opt.take() {
                f(is_notification_granted());
            }
        }) as Box<dyn FnMut(JsValue)>);
        let _ = promise.then(&cb);
        cb.forget();
    } else {
        on_done(is_notification_granted());
    }
}

pub fn is_notification_granted() -> bool {
    is_notification_supported() && Notification::permission() == NotificationPermission::Granted
}

pub fn send_browser_notification(title: &str, body: &str) {
    if !is_notification_granted() {
        return;
    }
    let opts = NotificationOptions::new();
    opts.set_body(body);
    let _ = Notification::new_with_options(title, &opts);
}

#[derive(Clone)]
struct Particle {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    size: f64,
    color: &'static str,
    angle: f64,
    spin: f64,
}

const CONFETTI_COLORS: [&str; 6] = [
    "#1C8D64", // Jade
    "#E35D35", // Terracotta
    "#E6A817", // Amber
    "#2364D2", // Cobalt
    "#0D8A9C", // Teal
    "#F43F5E", // Coral Rose
];

pub fn launch_confetti() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let Some(el) = document.get_element_by_id("confetti-canvas") else {
        return;
    };
    let Ok(canvas) = el.dyn_into::<HtmlCanvasElement>() else {
        return;
    };

    let width = window
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(1200.0);
    let height = window
        .inner_height()
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(800.0);

    canvas.set_width(width as u32);
    canvas.set_height(height as u32);

    let Ok(Some(ctx_obj)) = canvas.get_context("2d") else {
        return;
    };
    let Ok(ctx) = ctx_obj.dyn_into::<CanvasRenderingContext2d>() else {
        return;
    };

    let mut particles = Vec::with_capacity(140);
    for i in 0..140 {
        let rx = js_sys::Math::random();
        let ry = js_sys::Math::random();
        let rvx = (js_sys::Math::random() - 0.5) * 9.0;
        let rvy = -4.0 - js_sys::Math::random() * 10.0;
        particles.push(Particle {
            x: width * (0.15 + 0.7 * rx),
            y: height * (0.2 + 0.25 * ry),
            vx: rvx,
            vy: rvy,
            size: 6.0 + js_sys::Math::random() * 7.0,
            color: CONFETTI_COLORS[i % CONFETTI_COLORS.len()],
            angle: js_sys::Math::random() * std::f64::consts::TAU,
            spin: (js_sys::Math::random() - 0.5) * 0.25,
        });
    }

    let state = Rc::new(RefCell::new((particles, 0u32)));
    let f: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));
    let g = f.clone();

    let canvas_clone = canvas.clone();
    let window_clone = window.clone();
    *g.borrow_mut() = Some(Closure::wrap(Box::new(move || {
        let mut borrow = state.borrow_mut();
        let (ref mut parts, ref mut frame) = *borrow;
        *frame += 1;

        let w = canvas_clone.width() as f64;
        let h = canvas_clone.height() as f64;
        ctx.clear_rect(0.0, 0.0, w, h);

        let mut any_visible = false;
        for p in parts.iter_mut() {
            p.x += p.vx;
            p.y += p.vy;
            p.vy += 0.28; // gravity
            p.vx *= 0.992;
            p.angle += p.spin;

            if p.y < h + 40.0 {
                any_visible = true;
            }

            let _ = ctx.save();
            let _ = ctx.translate(p.x, p.y);
            let _ = ctx.rotate(p.angle);
            // Papel girando em 3D: achata conforme vira e escurece no verso.
            let flip = (p.angle * 3.0 + p.size).cos();
            let _ = ctx.scale(1.0, flip.abs().max(0.08));
            ctx.set_fill_style_str(p.color);
            ctx.fill_rect(-p.size * 0.5, -p.size * 0.3, p.size, p.size * 0.6);
            if flip < 0.0 {
                ctx.set_fill_style_str("rgba(0,0,0,0.22)");
                ctx.fill_rect(-p.size * 0.5, -p.size * 0.3, p.size, p.size * 0.6);
            }
            let _ = ctx.restore();
        }

        if any_visible && *frame < 210 {
            if let Some(cb) = f.borrow().as_ref() {
                let _ = window_clone.request_animation_frame(cb.as_ref().unchecked_ref());
            }
        } else {
            ctx.clear_rect(0.0, 0.0, w, h);
            *f.borrow_mut() = None;
        }
    }) as Box<dyn FnMut()>));

    if let Some(cb) = g.borrow().as_ref() {
        let _ = window.request_animation_frame(cb.as_ref().unchecked_ref());
    };
}
