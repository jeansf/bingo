//! Peças 3D sobre a cartela. Um segundo canvas transparente cobre o papel; a projeção é
//! oblíqua, com o plano do papel preso aos pixels, então cada peça pousa exatamente na sua
//! casa e ainda mostra a lateral, como quem olha uma cartela na mesa.

use std::cell::{Cell, RefCell};
use std::f32::consts::{FRAC_PI_2, TAU};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, HtmlElement};

use super::gl::{Batch, Frame, Instance, Renderer, NO_TILE};
use super::math::{ease_out, smoothstep, trs, v3, Mat4, Quat, V3};
use super::{letter_color, mesh, on_fonts_ready, rot_x, rot_y, rot_z, uniform, GOLD};
use crate::bingo::letter_for;
use crate::marker::Marker;
use crate::platform;

const PIECE: usize = 0;
const SPHERE: usize = 1;
const BEAN: usize = 2;
const STAMP_HANDLE: usize = 3;
const STAMP_BASE: usize = 4;
const GROUND: usize = 5;

/// Materiais do shader (campo livre da instância).
const KIND_CHIP: f32 = 1.0;
const KIND_COIN: f32 = 2.0;
const KIND_BEAN: f32 = 3.0;
pub(super) const KIND_BALL: f32 = 4.0;
pub(super) const KIND_PAPER: f32 = 5.0;

/// Altura do olho, em casas.
const EYE_H: f32 = 14.0;
/// O olho fica do lado do jogador, não a pino: é o que revela a espessura das peças.
const EYE_BACK: f32 = 5.0;
/// Luz do alto, à esquerda: a sombra cai para baixo e para a direita.
pub(super) const LIGHT: V3 = v3(-0.36, 0.95, -0.3);
pub(super) const SOFTBOX: V3 = v3(-0.62, 0.62, -0.48);

const FALL: f32 = 0.34;
pub(super) const SETTLED: f32 = 1.3;
const LEAVE: f32 = 0.18;
const JUMP: f32 = 0.55;
const STAMP: f32 = 0.62;
const FREE_CELL: usize = 12;

pub struct MarksInput {
    pub marker: Marker,
    pub numbers: [u8; 25],
    pub marked: [bool; 25],
    pub winning: Vec<usize>,
}

#[derive(Clone, Copy)]
struct Piece {
    /// Segundos desde que começou a cair; negativo enquanto espera a vez.
    t: f32,
    /// Segundos do salto de vitória, também negativo na espera.
    jump: Option<f32>,
    leaving: Option<f32>,
}

impl Piece {
    fn at(t: f32) -> Self {
        Self { t, jump: None, leaving: None }
    }

    fn is_still(&self) -> bool {
        self.t >= SETTLED && self.jump.is_none() && self.leaving.is_none()
    }
}

/// Deslocamento em relação ao repouso.
pub(super) struct Pose {
    pub offset: V3,
    pub rot: Quat,
    pub scale: f32,
}

/// Arremessada do lado do jogador, quica duas vezes e assenta bambeando.
pub(super) fn drop_pose(marker: Marker, t: f32) -> Pose {
    if t >= SETTLED {
        return Pose { offset: V3::ZERO, rot: Quat::IDENTITY, scale: 1.0 };
    }
    let u = (t / FALL).clamp(0.0, 1.0);
    let after = (t - FALL).max(0.0);
    let lively = if marker == Marker::Ball { 1.5 } else { 1.0 };
    let hop = |start: f32, len: f32, height: f32| {
        let k = ((after - start) / len).clamp(0.0, 1.0);
        height * lively * 4.0 * k * (1.0 - k)
    };
    let y = 3.0 * (1.0 - u * u) + hop(0.0, 0.21, 0.26) + hop(0.21, 0.12, 0.07);
    let away = (1.0 - u) * (1.0 - u * 0.4);
    // Some por completo em SETTLED, sem degrau.
    let wobble = (-after * 7.0).exp() * (1.0 - smoothstep(0.6, SETTLED - FALL, after)) * u.powi(4);
    let phase = after * 27.0;
    let tumble = match marker {
        Marker::Bean => rot_y((1.0 - u) * 4.0).mul(rot_x((1.0 - u) * -7.0)),
        Marker::Ball => rot_x((1.0 - u) * -5.0),
        _ => rot_x((1.0 - u) * -TAU),
    };
    let rock = match marker {
        Marker::Bean => rot_x(wobble * 0.5 * phase.sin()),
        Marker::Ball => rot_z(wobble * 0.25 * phase.sin()),
        _ => Quat::axis_angle(v3(phase.cos(), 0.0, phase.sin()), wobble * 0.2),
    };
    Pose {
        offset: v3(0.5 * away, y, 2.6 * away),
        rot: rock.mul(tumble),
        scale: smoothstep(-0.02, 0.07, t),
    }
}

/// Projeção em que um ponto do papel (y = 0) cai sempre no mesmo pixel, esteja o olho onde estiver.
pub(super) fn paper_projection(eye: V3, half_w: f32, half_h: f32) -> Mat4 {
    let (near, far) = (eye.y - 5.0, eye.y + 1.0);
    let a = (far + near) / (far - near);
    let b = -2.0 * far * near / (far - near);
    let mut m = [0.0; 16];
    m[0] = eye.y / half_w;
    m[4] = -eye.x / half_w;
    m[5] = eye.z / half_h;
    m[9] = -eye.y / half_h;
    m[6] = -a;
    m[14] = a * eye.y + b;
    m[7] = -1.0;
    m[15] = eye.y;
    m
}

fn build_meshes() -> Vec<mesh::Mesh> {
    vec![
        // Ficha e moeda: miolo rebaixado e borda chanfrada.
        mesh::lathe(
            &[
                (0.0, 0.84), (0.74, 0.84), (0.78, 1.0), (0.92, 1.0), (0.975, 0.93), (1.0, 0.78),
                (1.0, 0.22), (0.975, 0.07), (0.92, 0.0), (0.0, 0.0),
            ],
            false,
            64,
        ),
        mesh::sphere(40, 26),
        mesh::bean(40, 26),
        // Carimbo de escritório: pega torneada e base redonda.
        mesh::lathe(
            &[
                (0.0, 1.5), (0.14, 1.47), (0.25, 1.37), (0.29, 1.23), (0.25, 1.08), (0.14, 0.95),
                (0.1, 0.8), (0.1, 0.6), (0.15, 0.45), (0.27, 0.36), (0.38, 0.33),
            ],
            true,
            40,
        ),
        mesh::lathe(
            &[(0.0, 0.34), (0.4, 0.34), (0.42, 0.31), (0.42, 0.06), (0.4, 0.0), (0.0, 0.0)],
            false,
            48,
        ),
        mesh::ground(),
    ]
}

/// Onde o papel está dentro do canvas, em pixels CSS.
struct Layout {
    width: f32,
    height: f32,
    /// Centro da casa 0.
    origin: (f32, f32),
    /// Distância entre centros vizinhos.
    pitch: (f32, f32),
    /// Lado menor da casa: a unidade de medida da cena.
    unit: f32,
}

impl Layout {
    fn measure(canvas: &HtmlCanvasElement) -> Option<Layout> {
        let slot: HtmlElement = canvas.parent_element()?.dyn_into().ok()?;
        let grid: HtmlElement = web_sys::window()?
            .document()?
            .get_element_by_id("bingo-card-grid")?
            .dyn_into()
            .ok()?;
        // offset*, e não getBoundingClientRect: a cartela pode estar inclinada.
        let x = (grid.offset_left() - slot.offset_left()) as f32;
        let y = (grid.offset_top() - slot.offset_top()) as f32;
        const LINE: f32 = 2.0;
        let cell = |size: i32| (size as f32 - LINE * 6.0) / 5.0;
        let (w, h) = (cell(grid.offset_width()), cell(grid.offset_height()));
        (w > 4.0 && h > 4.0).then(|| Layout {
            width: canvas.client_width() as f32,
            height: canvas.client_height() as f32,
            origin: (x + LINE + w * 0.5, y + LINE + h * 0.5),
            pitch: (w + LINE, h + LINE),
            unit: w.min(h),
        })
    }

    fn cell(&self, idx: usize) -> V3 {
        let (col, row) = ((idx % 5) as f32, (idx / 5) as f32);
        v3(
            (self.origin.0 + col * self.pitch.0 - self.width * 0.5) / self.unit,
            0.0,
            (self.origin.1 + row * self.pitch.1 - self.height * 0.5) / self.unit,
        )
    }
}

struct Marks {
    canvas: HtmlCanvasElement,
    renderer: Option<Renderer>,
    marker: Marker,
    numbers: [u8; 25],
    pieces: [Option<Piece>; 25],
    winning: Vec<usize>,
    /// Casa e instante do carimbo em ação.
    stamp: Option<(usize, f32)>,
    /// Inclinação da cartela sob o mouse, em radianos.
    tilt: (f32, f32),
    tilt_target: (f32, f32),
    last_ts: f64,
    reduced_motion: bool,
}

thread_local! {
    static MARKS: RefCell<Option<Marks>> = const { RefCell::new(None) };
    static TRIED: Cell<bool> = const { Cell::new(false) };
    static FRAME_PENDING: Cell<bool> = const { Cell::new(false) };
    static FRAME_CB: RefCell<Option<Closure<dyn FnMut(f64)>>> = const { RefCell::new(None) };
}

impl Marks {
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
            marker: Marker::default(),
            numbers: [0; 25],
            pieces: [None; 25],
            winning: Vec::new(),
            stamp: None,
            tilt: (0.0, 0.0),
            tilt_target: (0.0, 0.0),
            last_ts: 0.0,
            reduced_motion: platform::prefers_reduced_motion(),
        })
    }

    fn apply(&mut self, input: MarksInput) {
        let same_card = self.numbers == input.numbers;
        let same_marker = self.marker == input.marker;
        // Carimbo é tinta no papel: a peça 3D só aparece durante a batida.
        let leaves_piece = input.marker != Marker::Stamp;
        let covers_free = input.marker.covers_number();
        if !same_card {
            self.pieces = [None; 25];
            self.winning.clear();
        }
        let mut waiting = 0.0;
        for idx in 0..25 {
            let wanted = if idx == FREE_CELL { covers_free } else { leaves_piece && input.marked[idx] };
            let current = self.pieces[idx].filter(|p| p.leaving.is_none());
            match (current, wanted) {
                (Some(_), true) if same_marker => {}
                (Some(_), false) if same_marker => {
                    self.pieces[idx] = Some(Piece { leaving: Some(0.0), ..Piece::at(SETTLED) });
                }
                (_, true) => {
                    // Ao trocar de marcador as peças chegam em cascata; ao abrir a cartela
                    // (ou recarregar) já estão lá.
                    let animate = same_card && !self.reduced_motion;
                    self.pieces[idx] = Some(Piece::at(if animate { -waiting } else { SETTLED }));
                    waiting += 0.035;
                }
                (_, false) => self.pieces[idx] = None,
            }
        }
        if self.reduced_motion {
            for p in &mut self.pieces {
                *p = p.filter(|p| p.leaving.is_none());
            }
        }
        if !input.winning.is_empty() && self.winning != input.winning && !self.reduced_motion {
            for (order, &idx) in input.winning.iter().enumerate() {
                if let Some(p) = self.pieces[idx].as_mut() {
                    // Espera a última peça pousar e sai em onda.
                    p.jump = Some(-0.55 - order as f32 * 0.07);
                }
            }
        }
        self.numbers = input.numbers;
        self.marker = input.marker;
        self.winning = input.winning;
    }

    fn update(&mut self, dt: f32) -> bool {
        for slot in &mut self.pieces {
            let Some(p) = slot else { continue };
            p.t = (p.t + dt).min(SETTLED);
            p.jump = p.jump.map(|j| j + dt).filter(|&j| j < JUMP);
            p.leaving = p.leaving.map(|l| l + dt);
            if p.leaving.is_some_and(|l| l >= LEAVE) {
                *slot = None;
            }
        }
        self.stamp = self.stamp.map(|(i, t)| (i, t + dt)).filter(|&(_, t)| t < STAMP);
        // Acompanha a transição da cartela no CSS, em vez de saltar.
        let ease = 1.0 - (-dt * 16.0).exp();
        let (dx, dy) = (self.tilt_target.0 - self.tilt.0, self.tilt_target.1 - self.tilt.1);
        let tilting = dx.abs() + dy.abs() > 1e-3;
        let step = if tilting { ease } else { 1.0 };
        self.tilt = (self.tilt.0 + dx * step, self.tilt.1 + dy * step);
        tilting || self.stamp.is_some() || self.pieces.iter().flatten().any(|p| !p.is_still())
    }

    fn piece_instance(&self, idx: usize, p: &Piece, rest: V3) -> Option<(usize, Instance)> {
        if p.t < 0.0 {
            return None;
        }
        let num = self.numbers[idx];
        let tile = if num == 0 { NO_TILE } else { num as f32 - 1.0 };
        // Cada peça para num ângulo um pouco diferente, sempre o mesmo para a mesma casa.
        let seed = ((idx * 47 + num as usize * 13) % 50) as f32 / 25.0 - 1.0;
        let pose = drop_pose(self.marker, p.t);
        let (mut offset, mut rot, mut scale) = (pose.offset, pose.rot, pose.scale);
        if let Some(j) = p.jump.filter(|&j| j > 0.0) {
            let u = j / JUMP;
            offset.y += 1.15 * 4.0 * u * (1.0 - u);
            rot = rot_x(-TAU * ease_out(u)).mul(rot);
        }
        if let Some(l) = p.leaving {
            let u = l / LEAVE;
            offset.y += 0.9 * u;
            scale *= 1.0 - u;
        }

        let (mesh, half, size, color, rough, kind, at, facing) = match self.marker {
            Marker::Chip => (
                PIECE, 0.085, v3(0.435, 0.17, 0.435), [0.56, 0.014, 0.014, 0.0], 0.42, KIND_CHIP,
                V3::ZERO, rot_y(seed * 0.16),
            ),
            Marker::Coin => (
                PIECE, 0.06, v3(0.425, 0.12, 0.425), GOLD, 0.16, KIND_COIN,
                V3::ZERO, rot_y(seed * 0.16),
            ),
            Marker::Ball => {
                let [r, g, b] = if num == 0 { letter_color('I') } else { letter_color(letter_for(num)) };
                (
                    SPHERE, 0.4, uniform(0.4), [r, g, b, 0.0], 0.04, KIND_BALL,
                    // Recuada para o miolo ficar no centro da casa apesar da altura.
                    v3(0.0, 0.0, 0.1), rot_y(seed * 0.1).mul(rot_x(-FRAC_PI_2 + 0.34)),
                )
            }
            _ => (
                BEAN, 0.2, v3(0.34, 0.36, 0.34), [0.56, 0.27, 0.10, 0.0], 0.1, KIND_BEAN,
                v3(0.15, 0.0, 0.19), rot_y(seed * 0.55),
            ),
        };
        // Um disco adernado apoia na borda: sobe o bastante para não atravessar o papel.
        let lean = (1.0 - rot.rotate(v3(0.0, 1.0, 0.0)).y.powi(2)).max(0.0).sqrt();
        let lift = if mesh == PIECE { size.x * lean * smoothstep(0.5, 0.0, offset.y) } else { 0.0 };
        let center = rest + at + offset + v3(0.0, half + lift, 0.0);
        let rot = rot.mul(facing);
        // A malha da ficha nasce na base; as outras, no centro.
        let base = if mesh == PIECE { rot.rotate(v3(0.0, -half * scale, 0.0)) } else { V3::ZERO };
        Some((
            mesh,
            Instance {
                model: trs(center + base, rot, size * scale.max(0.001)),
                color,
                extra: [tile, 1.0, rough, kind],
            },
        ))
    }

    /// O carimbo desce na mão do jogador, aperta e sai por onde veio.
    fn stamp_instances(&self, t: f32, rest: V3) -> [(usize, Instance); 2] {
        let u = t / STAMP;
        let down = smoothstep(0.0, 0.36, u) * (1.0 - smoothstep(0.52, 1.0, u));
        let press = smoothstep(0.32, 0.4, u) * (1.0 - smoothstep(0.46, 0.56, u));
        let pos = rest + v3(1.3, 2.4, 3.2) * (1.0 - down);
        let rot = rot_z(-0.5 * (1.0 - down)).mul(rot_x(0.12 + 0.7 * (1.0 - down)));
        let grow = smoothstep(0.0, 0.12, u) * (1.0 - smoothstep(0.88, 1.0, u));
        let size = v3(1.0, 1.0 - press * 0.06, 1.0) * grow.max(0.001);
        let make = |color: [f32; 4], rough: f32| Instance {
            model: trs(pos, rot, size),
            color,
            extra: [NO_TILE, 1.0, rough, 0.0],
        };
        [
            (STAMP_HANDLE, make([0.34, 0.1, 0.03, 0.0], 0.15)),
            (STAMP_BASE, make(GOLD, 0.2)),
        ]
    }

    fn compose(&self, layout: &Layout) -> Frame {
        let (half_w, half_h) = (
            layout.width * 0.5 / layout.unit,
            layout.height * 0.5 / layout.unit,
        );
        // A inclinação da cartela muda de onde a olhamos; exagerada, dá relevo às peças.
        let eye = v3(
            -self.tilt.1.tan() * EYE_H * 2.0,
            EYE_H,
            EYE_BACK + self.tilt.0.tan() * EYE_H * 2.0,
        );
        let mut batches: Vec<Batch> = (PIECE..=STAMP_BASE)
            .map(|mesh| Batch { mesh, instances: Vec::new() })
            .collect();
        let pieces = self.pieces.iter().enumerate().filter_map(|(idx, p)| {
            self.piece_instance(idx, p.as_ref()?, layout.cell(idx))
        });
        for (mesh, instance) in pieces {
            batches[mesh].instances.push(instance);
        }
        if let Some((idx, t)) = self.stamp {
            for (mesh, instance) in self.stamp_instances(t, layout.cell(idx)) {
                batches[mesh].instances.push(instance);
            }
        }
        Frame {
            view_proj: paper_projection(eye, half_w, half_h),
            eye,
            batches,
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
        }
    }

    fn frame(&mut self, ts: f64) -> bool {
        if !self.canvas.is_connected() || self.renderer.is_none() {
            self.last_ts = 0.0;
            return false;
        }
        let dt = if self.last_ts > 0.0 { (ts - self.last_ts) as f32 / 1000.0 } else { 1.0 / 60.0 };
        self.last_ts = ts;
        let active = self.update(dt.clamp(0.001, 0.05));
        if let (Some(layout), Some(renderer)) = (Layout::measure(&self.canvas), &self.renderer) {
            let dpr = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio()).min(2.0) as f32;
            let (w, h) = ((layout.width * dpr) as u32, (layout.height * dpr) as u32);
            if w > 1 && h > 1 {
                if self.canvas.width() != w || self.canvas.height() != h {
                    self.canvas.set_width(w);
                    self.canvas.set_height(h);
                }
                renderer.render(&self.compose(&layout), w as i32, h as i32, SPHERE, GROUND);
            }
        }
        if !active {
            self.last_ts = 0.0;
        }
        active
    }
}

fn with_marks<R>(f: impl FnOnce(&mut Marks) -> R) -> Option<R> {
    MARKS.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// `false` sem WebGL2 ou com o contexto perdido: a cartela usa então os marcadores em CSS.
pub fn available() -> bool {
    if !TRIED.replace(true) {
        let marks = Marks::new();
        if let Some(m) = &marks {
            keep_alive(
                &m.canvas,
                |canvas| {
                    let renderer = canvas.and_then(|c| Renderer::new(c, &build_meshes()).ok());
                    with_marks(|m| m.renderer = renderer);
                },
                || {
                    with_marks(|m| m.renderer.as_ref().map(|r| r.paint_atlas()));
                },
                request_frame,
            );
        }
        MARKS.with(|cell| *cell.borrow_mut() = marks);
    }
    with_marks(|m| m.renderer.is_some()).unwrap_or(false)
}

/// Recoloca o canvas sobre a cartela recém-renderizada e anima o que mudou.
pub fn attach(input: MarksInput, stamped: Option<usize>) {
    let Some(slot) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("marks-slot"))
    else {
        return;
    };
    with_marks(|m| {
        let _ = slot.append_child(&m.canvas);
        if input.marker != Marker::Stamp {
            m.stamp = None;
        } else if let Some(idx) = stamped.filter(|_| !m.reduced_motion) {
            m.stamp = Some((idx, 0.0));
        }
        m.apply(input);
    });
    request_frame();
}

/// Inclinação atual da cartela, em graus.
pub fn set_tilt(rx: f32, ry: f32) {
    let moves = with_marks(|m| {
        if !m.reduced_motion {
            m.tilt_target = (rx.to_radians(), ry.to_radians());
        }
        !m.reduced_motion
    });
    if moves == Some(true) {
        request_frame();
    }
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
                if with_marks(|m| m.frame(ts)).unwrap_or(false) {
                    request_frame();
                }
            }) as Box<dyn FnMut(f64)>)
        });
        if let Some(w) = web_sys::window() {
            let _ = w.request_animation_frame(cb.as_ref().unchecked_ref());
        }
    });
}

/// O que todo canvas avulso precisa: sobreviver à perda do contexto, acompanhar o tamanho da
/// tela e repintar os números quando a fonte chega. `rebuild(None)` descarta o renderizador.
pub(super) fn keep_alive(
    canvas: &HtmlCanvasElement,
    rebuild: fn(Option<&HtmlCanvasElement>),
    repaint: fn(),
    redraw: fn(),
) {
    let lost = Closure::wrap(Box::new(move |e: web_sys::Event| {
        e.prevent_default();
        rebuild(None);
        crate::app::render_now();
    }) as Box<dyn FnMut(web_sys::Event)>);
    let _ = canvas.add_event_listener_with_callback("webglcontextlost", lost.as_ref().unchecked_ref());
    lost.forget();

    let target = canvas.clone();
    let restored = Closure::wrap(Box::new(move || {
        rebuild(Some(&target));
        crate::app::render_now();
    }) as Box<dyn FnMut()>);
    let _ = canvas
        .add_event_listener_with_callback("webglcontextrestored", restored.as_ref().unchecked_ref());
    restored.forget();

    // A altura da tela muda quando a barra do navegador aparece e some no celular.
    if let Some(w) = web_sys::window() {
        let resized = Closure::wrap(Box::new(redraw) as Box<dyn FnMut()>);
        let _ = w.add_event_listener_with_callback("resize", resized.as_ref().unchecked_ref());
        resized.forget();
    }
    on_fonts_ready(move || {
        repaint();
        redraw();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_points_ignore_where_the_eye_is() {
        for eye in [v3(0.0, 14.0, 5.0), v3(-2.0, 14.0, 3.0)] {
            let m = paper_projection(eye, 3.0, 4.0);
            let ndc = |p: V3| {
                let row = |r: usize| m[r] * p.x + m[4 + r] * p.y + m[8 + r] * p.z + m[12 + r];
                (row(0) / row(3), row(1) / row(3), row(2) / row(3))
            };
            let (x, y, far) = ndc(v3(1.5, 0.0, -2.0));
            assert!((x - 0.5).abs() < 1e-5 && (y - 0.5).abs() < 1e-5);
            // Mais alto é mais perto, e tudo que a cena usa cabe no volume visível.
            let (_, _, near) = ndc(v3(1.5, 3.5, -2.0));
            assert!(-1.0 < near && near < far && far < 1.0);
        }
    }

    #[test]
    fn pieces_land_without_jumps_or_sinking() {
        for marker in [Marker::Chip, Marker::Coin, Marker::Ball, Marker::Bean] {
            let mut last = drop_pose(marker, 0.0).offset;
            for i in 1..400 {
                let t = i as f32 * 0.004;
                let pose = drop_pose(marker, t);
                assert!(pose.offset.y >= -1e-4, "{marker:?} afundou em {t}");
                assert!((pose.offset - last).len() < 0.15, "{marker:?} saltou em {t}");
                last = pose.offset;
            }
            let just_before = drop_pose(marker, SETTLED - 0.001);
            assert!(just_before.offset.len() < 1e-3);
            assert!(just_before.rot.v.len() < 1e-2, "{marker:?} para de estalo");
        }
    }
}
