//! Bandeja das bolas que já saíram: um canvas transparente sobre os berços desenhados em CSS,
//! com a mesma projeção presa aos pixels das peças da cartela (`marks.rs`).

use std::cell::{Cell, RefCell};
use std::f32::consts::FRAC_PI_2;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, HtmlElement};

use super::gl::{Batch, Frame, Instance, Renderer, NO_TILE};
use super::marks::{self, drop_pose, paper_projection, KIND_BALL, KIND_PAPER, LIGHT, SETTLED, SOFTBOX};
use super::math::{trs, v3, Quat, V3};
use super::{letter_color, mesh, rot_x, rot_y, uniform};
use crate::bingo::letter_for;
use crate::marker::Marker;
use crate::platform;

const SPHERE: usize = 0;
const GROUND: usize = 1;

/// Bem alto: de perto, a perspectiva tirava as bolas das pontas do centro do berço.
const EYE: V3 = v3(0.0, 90.0, 26.0);
const RADIUS: f32 = 0.44;
/// A bola assenta no berço: o centro fica abaixo de um raio acima da madeira.
const SEAT: f32 = 0.3;
/// Dá tempo de ver o número no copo antes de a bola cair aqui.
const DELAY: f32 = 0.55;

struct Rack {
    canvas: HtmlCanvasElement,
    renderer: Option<Renderer>,
    drawn: Vec<u8>,
    /// Bola caindo e segundos desde o início (negativo na espera).
    falling: Option<(u8, f32)>,
    last_ts: f64,
    reduced_motion: bool,
}

thread_local! {
    static RACK: RefCell<Option<Rack>> = const { RefCell::new(None) };
    static TRIED: Cell<bool> = const { Cell::new(false) };
    static FRAME_PENDING: Cell<bool> = const { Cell::new(false) };
    static FRAME_CB: RefCell<Option<Closure<dyn FnMut(f64)>>> = const { RefCell::new(None) };
}

fn build_meshes() -> Vec<mesh::Mesh> {
    vec![mesh::sphere(28, 18), mesh::ground()]
}

/// A única bola nova, quando `now` continua `before`. Ao abrir a tela ou recuperar a conexão
/// chegam várias de uma vez, e elas já aparecem no lugar.
fn newcomer(before: &[u8], now: &[u8]) -> Option<u8> {
    now.split_last().filter(|(_, rest)| *rest == before).map(|(&n, _)| n)
}

impl Rack {
    fn new() -> Option<Self> {
        let canvas: HtmlCanvasElement = web_sys::window()?
            .document()?
            .create_element("canvas")
            .ok()?
            .dyn_into()
            .ok()?;
        canvas.set_class_name("marks-canvas");
        let renderer = Renderer::new(&canvas, &build_meshes()).ok()?;
        Some(Self {
            canvas,
            renderer: Some(renderer),
            drawn: Vec::new(),
            falling: None,
            last_ts: 0.0,
            reduced_motion: platform::prefers_reduced_motion(),
        })
    }

    fn apply(&mut self, drawn: &[u8]) {
        if self.drawn == drawn {
            return;
        }
        self.falling = newcomer(&self.drawn, drawn)
            .filter(|_| !self.reduced_motion)
            .map(|n| (n, -DELAY));
        self.drawn = drawn.to_vec();
    }

    fn ball(&self, num: u8, cell: V3) -> Option<Instance> {
        let t = self.falling.filter(|f| f.0 == num).map_or(SETTLED, |f| f.1);
        if t < 0.0 {
            return None;
        }
        let pose = drop_pose(Marker::Ball, t);
        // Cada bola para um pouco torta, sempre igual para o mesmo número.
        let seed = (num as u32 * 37 % 50) as f32 / 25.0 - 1.0;
        let facing = rot_y(seed * 0.12).mul(rot_x(-FRAC_PI_2 + 0.26));
        let recede = v3(0.0, 0.0, SEAT * EYE.z / EYE.y);
        let [r, g, b] = letter_color(letter_for(num));
        Some(Instance {
            model: trs(
                cell + recede + pose.offset + v3(0.0, SEAT, 0.0),
                pose.rot.mul(facing),
                uniform(RADIUS * pose.scale.max(0.001)),
            ),
            color: [r, g, b, 0.0],
            extra: [num as f32 - 1.0, 1.0, 0.04, KIND_BALL],
        })
    }

    /// Lê do DOM onde está cada berço, para o CSS poder arrumar a bandeja como quiser.
    fn compose(&self, width: f32, height: f32) -> Option<Frame> {
        let slot: HtmlElement = self.canvas.parent_element()?.dyn_into().ok()?;
        let doc = web_sys::window()?.document()?;
        let (left, top) = (slot.offset_left() as f32, slot.offset_top() as f32);
        let mut unit = 0.0;
        let mut balls = Vec::with_capacity(self.drawn.len());
        for &num in &self.drawn {
            let Some(well) = doc
                .get_element_by_id(&format!("well-{num}"))
                .and_then(|e| e.dyn_into::<HtmlElement>().ok())
            else {
                continue;
            };
            let size = well.offset_width() as f32;
            if size < 4.0 {
                return None;
            }
            unit = size;
            let x = well.offset_left() as f32 - left + size * 0.5 - width * 0.5;
            let y = well.offset_top() as f32 - top + well.offset_height() as f32 * 0.5 - height * 0.5;
            balls.extend(self.ball(num, v3(x / size, 0.0, y / size)));
        }
        if unit == 0.0 {
            unit = width.max(1.0);
        }
        let (half_w, half_h) = (width * 0.5 / unit, height * 0.5 / unit);
        Some(Frame {
            view_proj: paper_projection(EYE, half_w, half_h),
            eye: EYE,
            batches: vec![Batch { mesh: SPHERE, instances: balls }],
            glass: None,
            ground: Some(Instance {
                model: trs(V3::ZERO, Quat::IDENTITY, v3(half_w, 1.0, half_h)),
                color: [0.0; 4],
                extra: [NO_TILE, 1.0, 1.0, KIND_PAPER],
            }),
            shadow_center: V3::ZERO,
            shadow_half: half_w.max(half_h) * 1.12,
            shadows: true,
            light: LIGHT,
            softbox: SOFTBOX,
        })
    }

    fn frame(&mut self, ts: f64) -> bool {
        if !self.canvas.is_connected() || self.renderer.is_none() {
            self.last_ts = 0.0;
            return false;
        }
        let dt = if self.last_ts > 0.0 { (ts - self.last_ts) as f32 / 1000.0 } else { 1.0 / 60.0 };
        self.last_ts = ts;
        self.falling = self
            .falling
            .map(|(n, t)| (n, t + dt.clamp(0.001, 0.05)))
            .filter(|f| f.1 < SETTLED);
        let active = self.falling.is_some();

        let (width, height) = (self.canvas.client_width() as f32, self.canvas.client_height() as f32);
        let dpr = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio()).min(2.0) as f32;
        let (w, h) = ((width * dpr) as u32, (height * dpr) as u32);
        if w > 1 && h > 1 {
            if let (Some(frame), Some(renderer)) = (self.compose(width, height), &self.renderer) {
                if self.canvas.width() != w || self.canvas.height() != h {
                    self.canvas.set_width(w);
                    self.canvas.set_height(h);
                }
                renderer.render(&frame, w as i32, h as i32, SPHERE, GROUND);
            }
        }
        if !active {
            self.last_ts = 0.0;
        }
        active
    }
}

fn with_rack<R>(f: impl FnOnce(&mut Rack) -> R) -> Option<R> {
    RACK.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// `false` sem WebGL2 ou com o contexto perdido: a bandeja usa então bolas em CSS.
pub fn available() -> bool {
    if !TRIED.replace(true) {
        let rack = Rack::new();
        if let Some(r) = &rack {
            marks::keep_alive(
                &r.canvas,
                |canvas| {
                    let renderer = canvas.and_then(|c| Renderer::new(c, &build_meshes()).ok());
                    with_rack(|r| r.renderer = renderer);
                },
                || {
                    with_rack(|r| r.renderer.as_ref().map(|r| r.paint_atlas()));
                },
                request_frame,
            );
        }
        RACK.with(|cell| *cell.borrow_mut() = rack);
    }
    with_rack(|r| r.renderer.is_some()).unwrap_or(false)
}

/// Recoloca o canvas sobre a bandeja recém-renderizada, se ela estiver na tela.
pub fn attach(drawn: &[u8]) {
    let Some(slot) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("rack-slot"))
    else {
        return;
    };
    if !available() {
        return;
    }
    with_rack(|r| {
        let _ = slot.append_child(&r.canvas);
        r.apply(drawn);
    });
    request_frame();
}

fn request_frame() {
    if FRAME_PENDING.replace(true) {
        return;
    }
    FRAME_CB.with(|cell| {
        let mut cb = cell.borrow_mut();
        let cb = cb.get_or_insert_with(|| {
            Closure::wrap(Box::new(|ts: f64| {
                FRAME_PENDING.set(false);
                if with_rack(|r| r.frame(ts)).unwrap_or(false) {
                    request_frame();
                }
            }) as Box<dyn FnMut(f64)>)
        });
        if let Some(w) = web_sys::window() {
            let _ = w.request_animation_frame(cb.as_ref().unchecked_ref());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::newcomer;

    #[test]
    fn only_a_single_new_ball_falls() {
        assert_eq!(newcomer(&[3, 9], &[3, 9, 40]), Some(40));
        assert_eq!(newcomer(&[], &[7]), Some(7));
        assert_eq!(newcomer(&[3], &[3, 9, 40]), None, "voltou de uma queda de conexão");
        assert_eq!(newcomer(&[3, 9], &[]), None, "nova rodada");
    }
}
