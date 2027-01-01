//! Cena 3D do jogo. Um único `<canvas>` WebGL vive fora do ciclo de `innerHTML` da interface:
//! a cada render ele é recolocado no `#scene-slot` da tela atual, sem perder contexto nem animação.
//! Sem WebGL2, `available()` é falso e a interface usa o globo em CSS.

mod gl;
pub mod marks;
mod math;
mod mesh;
mod physics;
pub mod rack;
mod track;

use std::cell::{Cell, RefCell};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, PointerEvent};

use crate::bingo::letter_for;
use crate::platform;
use gl::{
    Batch, Frame, Instance, Renderer, NO_TILE, TABLE_LIGHT, TABLE_SOFTBOX, TILE_LETTERS, TILE_UNKNOWN,
};
use math::{ease_out, look_at, mat_mul, perspective, smoothstep, trs, v3, Quat, V3};
use physics::{Drum, BALL_R};
use track::Track;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// As cinco bolas B-I-N-G-O da tela inicial.
    Home,
    /// O globo de sorteio completo.
    Globe,
    /// Uma bola só, na barra da aba Cartela.
    Rail,
    /// Troféu com os números vencedores em órbita.
    Winner,
}

pub struct SceneInput {
    pub mode: Mode,
    pub drawn: Vec<u8>,
    pub rolling: bool,
    /// Segundos até o globo parar com o bico para baixo.
    pub stops_in: f32,
    /// Bola que já saiu do globo mas ainda não foi anunciada, e há quantos segundos.
    pub on_rail: Option<(u8, f32)>,
    pub winning: Vec<u8>,
}

/// Quanto tempo antes do anúncio a bola é solta do globo.
pub const RAIL_MS: u32 = 2800;

const SPHERE: usize = 0;
const WIRE: usize = 1;
const ROD: usize = 2;
const DISC: usize = 3;
const NOZZLE: usize = 4;
const TROUGH: usize = 5;
const CUP_RING: usize = 6;
const GROUND: usize = 7;
const TROPHY: usize = 8;
const HANDLE: usize = 9;
const POST: usize = 10;
const RAIL: usize = 11;
const OPEN_RING: usize = 12;
const CATCH_RING: usize = 13;

const DRUM_CENTER: V3 = v3(0.0, 2.17, 0.0);
/// Centro da bola quando ela passa pela boca do globo e quando cai no copo.
const MOUTH: V3 = v3(0.0, DRUM_CENTER.y - 1.0 + BALL_R, 0.0);
const CUP: V3 = v3(-1.08, 0.0, 1.22);
const CUP_REST: V3 = v3(CUP.x, 0.2, CUP.z);
/// Tempo para a bola sorteada chegar à boca do globo.
const PULL_SECS: f32 = 0.55;
/// A portinha do bico abre neste tempo, com o globo já parado.
const GATE_SECS: f32 = 0.22;
/// Quanto o globo ainda gira depois que a bola sorteada é escolhida.
pub const COAST_SECS: f32 = PULL_SECS - GATE_SECS;
/// Distância do centro do globo ao topo do bico, e abertura do arame que passa por ele (rad).
const NOZZLE_AT: f32 = 0.955;
const NOZZLE_GAP: f32 = 0.5;
/// Alvo, inclinação e meia largura/altura do enquadramento, com folga para o bico passar no alto.
const GLOBE_VIEW: (V3, f32, f32, f32) = (v3(0.0, 1.34, 0.25), 0.2, 1.98, 2.07);
const HERO_R: f32 = 0.42;
const SLOT_R: f32 = 0.2;
const TRAY_Z: f32 = 1.45;
const HISTORY: usize = 4;
/// Duração da virada que mostra o número, e da troca da bola na barra da cartela.
const REVEAL_SECS: f32 = 0.6;

const BRASS: [f32; 4] = [0.78, 0.52, 0.2, 1.0];
const WOOD: [f32; 4] = [0.115, 0.036, 0.013, 0.0];
const GOLD: [f32; 4] = [0.95, 0.62, 0.17, 1.0];

/// Impulso e giro mínimos para soltar o globo valer um sorteio: um esbarrão não sorteia.
const THROW_SPEED: f32 = 3.0;
const THROW_SWEEP: f32 = 0.5;

/// O gesto em andamento sobre a cena.
struct Drag {
    pointer: i32,
    at: (f32, f32),
    kind: DragKind,
    /// Altura do dedo nos últimos instantes (ms, pixels), para medir o impulso ao soltar.
    trail: Vec<(f64, f32)>,
}

impl Drag {
    fn track(&mut self, now: f64, y: f32) {
        self.trail.push((now, y));
        // Guarda uma amostra além da janela: em aparelho lento o navegador junta os movimentos
        // e elas chegam bem espaçadas.
        while self.trail.len() > 2 && now - self.trail[1].0 > 100.0 {
            self.trail.remove(0);
        }
    }

    /// Pixels por segundo no fim do gesto; zero se o dedo parou antes de soltar.
    fn speed(&self, now: f64) -> f32 {
        match (self.trail.first(), self.trail.last()) {
            (Some(&(t0, y0)), Some(&(t1, y1))) if t1 > t0 && now - t1 < 100.0 => {
                (y1 - y0) / ((t1 - t0) / 1000.0) as f32
            }
            _ => 0.0,
        }
    }
}

enum DragKind {
    /// Gira a câmera.
    Look,
    /// Pegou no globo, mas ainda não se sabe se vai girá-lo ou olhar em volta. Traz os
    /// radianos por pixel.
    Undecided(f32),
    /// Gira o globo: radianos por pixel e quanto já girou.
    Spin(f32, f32),
}

/// Troca da bola na barra da aba Cartela.
struct Reveal {
    num: u8,
    /// Progresso de 0 a 1.
    t: f32,
    rot: Quat,
}

/// A viagem da bola sorteada, da boca do globo ao copo.
struct Run {
    num: u8,
    secs: f32,
    /// Orientação ao sair do globo; `None` enquanto ainda está lá dentro.
    freed: Option<(V3, Quat)>,
    s: f32,
    v: f32,
    /// Progresso da virada que mostra o número, de 0 a 1.
    shown: f32,
}

impl Run {
    fn new(num: u8) -> Self {
        Self { num, secs: 0.0, freed: None, s: 0.0, v: 0.0, shown: 0.0 }
    }
}

struct Scene {
    canvas: HtmlCanvasElement,
    renderer: Option<Renderer>,
    mode: Mode,
    mode_time: f32,
    drum: Option<Drum>,
    drawn: Vec<u8>,
    rolling: bool,
    winning: Vec<u8>,
    reveal: Option<Reveal>,
    run: Option<Run>,
    /// Portinha do bico: 0 fechada, 1 aberta.
    gate: f32,
    track: Track,
    rail_angle: f32,
    rail_tile: u8,
    home_spin: [f32; 5],
    yaw: f32,
    pitch: f32,
    dragging: Option<Drag>,
    last_ts: f64,
    slow_frames: f32,
    /// 2 = completo, 1 = resolução menor, 0 = também sem sombras.
    quality: u8,
    reduced_motion: bool,
}

thread_local! {
    static SCENE: RefCell<Option<Scene>> = const { RefCell::new(None) };
    static TRIED: Cell<bool> = const { Cell::new(false) };
    static FRAME_PENDING: Cell<bool> = const { Cell::new(false) };
    static FRAME_CB: RefCell<Option<Closure<dyn FnMut(f64)>>> = const { RefCell::new(None) };
}

fn build_meshes() -> Vec<mesh::Mesh> {
    vec![
        mesh::sphere(40, 26),
        mesh::torus(0.016, TAU, 96, 6),
        mesh::lathe(&[(0.0, 0.5), (1.0, 0.5), (1.0, -0.5), (0.0, -0.5)], false, 20),
        mesh::lathe(
            &[(0.0, 1.0), (0.93, 1.0), (0.97, 0.9), (1.0, 0.6), (1.0, 0.0)],
            false,
            64,
        ),
        // Bico do globo: flange rente à gaiola, gargalo justo para a bola e borda enrolada.
        mesh::lathe(
            &[
                (0.172, 0.0), (0.26, 0.0), (0.278, -0.008), (0.28, -0.022), (0.266, -0.034), (0.226, -0.042),
                (0.206, -0.058), (0.2, -0.085), (0.198, -0.13), (0.204, -0.142), (0.222, -0.147),
                (0.232, -0.158), (0.231, -0.172), (0.218, -0.183), (0.196, -0.185), (0.178, -0.176),
                (0.172, -0.16), (0.172, 0.0),
            ],
            true,
            44,
        ),
        mesh::trough(0.14),
        mesh::lathe(
            &[(0.25, 0.05), (0.29, 0.13), (0.33, 0.13), (0.36, 0.0)],
            false,
            36,
        ),
        mesh::ground(),
        mesh::lathe(
            &[
                (0.0, 1.12), (0.28, 1.16), (0.47, 1.34), (0.57, 1.62), (0.62, 1.92), (0.66, 1.95),
                (0.69, 1.92), (0.65, 1.62), (0.55, 1.28), (0.36, 1.05), (0.15, 0.94), (0.09, 0.84),
                (0.08, 0.68), (0.15, 0.61), (0.15, 0.56), (0.08, 0.49), (0.12, 0.41), (0.32, 0.33),
                (0.37, 0.28),
            ],
            true,
            56,
        ),
        mesh::torus(0.14, PI * 1.15, 40, 12),
        mesh::lathe(
            &[(0.0, 1.03), (0.05, 1.02), (0.075, 0.96), (0.055, 0.9), (0.05, 0.5), (0.075, 0.08), (0.13, 0.0)],
            true,
            20,
        ),
        Track::new(MOUTH, CUP_REST).mesh(),
        mesh::torus(0.016, TAU - NOZZLE_GAP, 96, 6),
        mesh::torus(0.1, TAU, 48, 10),
    ]
}

/// Cor linear de cada letra, a mesma da folha de estilo.
fn letter_color(letter: char) -> [f32; 3] {
    let srgb: [f32; 3] = match letter {
        'B' => [0.106, 0.408, 0.855],
        'I' => [0.894, 0.259, 0.145],
        'N' => [0.93, 0.62, 0.04],
        'G' => [0.109, 0.60, 0.40],
        'O' => [0.094, 0.514, 0.584],
        _ => [0.62, 0.58, 0.51],
    };
    srgb.map(|c| c.powf(2.2))
}

fn ball_instance(num: u8, pos: V3, rot: Quat, radius: f32, ao: f32) -> Instance {
    let [r, g, b] = letter_color(letter_for(num));
    Instance {
        model: trs(pos, rot, v3(radius, radius, radius)),
        color: [r, g, b, 0.0],
        extra: [num as f32 - 1.0, ao, 0.04, 0.0],
    }
}

fn part(pos: V3, rot: Quat, scale: V3, color: [f32; 4], rough: f32) -> Instance {
    Instance {
        model: trs(pos, rot, scale),
        color,
        extra: [NO_TILE, 1.0, rough, 0.0],
    }
}

fn uniform(s: f32) -> V3 {
    v3(s, s, s)
}

fn rot_x(a: f32) -> Quat {
    Quat::axis_angle(v3(1.0, 0.0, 0.0), a)
}
fn rot_y(a: f32) -> Quat {
    Quat::axis_angle(v3(0.0, 1.0, 0.0), a)
}
fn rot_z(a: f32) -> Quat {
    Quat::axis_angle(v3(0.0, 0.0, 1.0), a)
}

/// Lugar e raio de cada bola já sorteada: 0 é a atual, no copo; as demais descansam na calha.
fn tray_slot(i: usize) -> (V3, f32) {
    if i == 0 {
        (v3(CUP.x, 0.44, CUP.z), HERO_R)
    } else {
        (v3(-0.3 + (i as f32 - 1.0) * 0.45, 0.235, TRAY_Z), SLOT_R)
    }
}

impl Scene {
    fn new() -> Option<Self> {
        let canvas: HtmlCanvasElement = web_sys::window()?
            .document()?
            .create_element("canvas")
            .ok()?
            .dyn_into()
            .ok()?;
        canvas.set_class_name("scene-canvas");
        let _ = canvas.set_attribute("aria-hidden", "true");
        let renderer = match Renderer::new(&canvas, &build_meshes()) {
            Ok(r) => r,
            Err(e) => {
                web_sys::console::info_2(&JsValue::from_str("3D desativado:"), &e);
                return None;
            }
        };
        Some(Self {
            canvas,
            renderer: Some(renderer),
            mode: Mode::Home,
            mode_time: 0.0,
            drum: None,
            drawn: Vec::new(),
            rolling: false,
            winning: Vec::new(),
            reveal: None,
            run: None,
            gate: 0.0,
            track: Track::new(MOUTH, CUP_REST),
            rail_angle: 0.0,
            rail_tile: TILE_UNKNOWN as u8 + 1,
            home_spin: [0.0; 5],
            yaw: 0.0,
            pitch: 0.0,
            dragging: None,
            last_ts: 0.0,
            slow_frames: 0.0,
            quality: 2,
            reduced_motion: platform::prefers_reduced_motion(),
        })
    }

    fn apply(&mut self, input: SceneInput) {
        let same_mode = self.mode == input.mode;
        if !same_mode {
            self.mode = input.mode;
            self.mode_time = 0.0;
            self.reveal = None;
            self.run = None;
            self.yaw = 0.0;
            self.pitch = 0.0;
            self.dragging = None;
        }
        let new_ball = input
            .drawn
            .split_last()
            .filter(|(_, rest)| same_mode && *rest == self.drawn.as_slice())
            .map(|(&n, _)| n);

        if self.mode == Mode::Globe {
            let drum = self.drum.get_or_insert_with(|| {
                let mut d = Drum::new((js_sys::Math::random() * 4e9) as u32);
                d.set_remaining(&input.drawn);
                d.settle();
                d
            });
            if input.rolling && !(self.rolling && same_mode) {
                // O sorteio toma o globo da mão de quem estiver brincando com ele.
                if matches!(self.dragging, Some(Drag { kind: DragKind::Spin(..), .. })) {
                    self.dragging = None;
                    drum.release(drum.omega);
                }
                if !self.reduced_motion {
                    drum.turn_for(input.stops_in);
                }
            }
            match (input.on_rail, new_ball) {
                (Some((num, elapsed)), _) if self.run.as_ref().is_none_or(|r| r.num != num) => {
                    let mut run = Run::new(num);
                    // Quem abriu a aba no meio da viagem pega a bola onde ela já está.
                    if elapsed > PULL_SECS {
                        run.secs = elapsed;
                        run.freed = Some((MOUTH, Quat::IDENTITY));
                        self.track.roll(&mut run.s, &mut run.v, elapsed - PULL_SECS);
                    }
                    self.run = Some(run);
                }
                // Sala de versão antiga: o número chega sem aviso prévio.
                (None, Some(num)) if self.run.as_ref().is_none_or(|r| r.num != num) => {
                    self.run = Some(Run::new(num));
                }
                // Sorteio interrompido: a bola volta para o globo.
                (None, None) if self.run.as_ref().is_some_and(|r| !input.drawn.contains(&r.num)) => {
                    self.run = None;
                }
                _ => {}
            }
            if self.reduced_motion {
                self.run = None;
            }
            drum.leaving = self.run.as_ref().filter(|r| r.freed.is_none()).map(|r| r.num);
            let mut gone = input.drawn.clone();
            // Enquanto não sai pela boca, a sorteada continua sendo uma das bolas do globo.
            match &self.run {
                Some(r) if r.freed.is_some() => gone.push(r.num),
                Some(r) => gone.retain(|&n| n != r.num),
                None => {}
            }
            drum.set_remaining(&gone);
        } else if let (Mode::Rail, Some(num)) = (self.mode, new_ball) {
            self.reveal = Some(Reveal {
                num,
                t: 0.0,
                rot: rot_x(self.rail_angle),
            });
        }
        if self.drawn != input.drawn && new_ball.is_none() {
            self.reveal = None;
            self.run = None;
        }
        if self.reduced_motion {
            self.reveal = None;
        }
        self.drawn = input.drawn;
        self.rolling = input.rolling;
        self.winning = input.winning;
    }

    fn update_run(&mut self, dt: f32) -> bool {
        let (Some(run), Some(drum)) = (self.run.as_mut(), self.drum.as_mut()) else {
            return false;
        };
        let opening = run.secs > COAST_SECS && run.s < 0.45 && drum.is_parked();
        self.gate += (f32::from(u8::from(opening)) - self.gate) * (1.0 - (-dt * 18.0).exp());
        let announced = self.drawn.last() == Some(&run.num);
        // Número já anunciado com a bola a caminho (rede ou aparelho lento): ela se apressa.
        let dt = if announced && run.s < self.track.length() { dt * 2.5 } else { dt };
        run.secs += dt;
        if run.freed.is_none() {
            if run.secs >= PULL_SECS && drum.is_parked() {
                let ball = drum.take(run.num);
                run.freed = Some(ball.map_or((MOUTH, Quat::IDENTITY), |b| (b.pos + DRUM_CENTER, b.rot)));
            }
        } else if run.s < self.track.length() {
            self.track.roll(&mut run.s, &mut run.v, dt);
        } else if announced {
            run.shown += dt / REVEAL_SECS;
            if run.shown >= 1.0 {
                self.run = None;
                self.gate = 0.0;
            }
        }
        true
    }

    /// Avança as animações. Devolve `false` quando não há mais nada se mexendo.
    fn update(&mut self, dt: f32) -> bool {
        // O sorteio segue o relógio mesmo com poucos quadros; o resto só não pode dar saltos.
        let mut active = self.update_run(dt);
        if let (Mode::Globe, Some(d)) = (self.mode, self.drum.as_mut()) {
            d.advance(dt);
            active |= !d.is_calm();
        }
        let dt = dt.min(0.05);
        self.mode_time += dt;

        if self.dragging.is_some() {
            active = true;
        } else if self.mode == Mode::Winner && !self.reduced_motion {
            self.yaw += dt * 0.35;
        } else if self.mode != Mode::Home && (self.yaw.abs() > 0.002 || self.pitch.abs() > 0.002) {
            // Volta sozinho para a posição em que os números ficam legíveis.
            let k = (-dt * 3.5).exp();
            self.yaw *= k;
            self.pitch *= k;
            active = true;
        }

        if let Some(r) = self.reveal.as_mut() {
            r.t += dt / REVEAL_SECS;
            if r.t >= 1.0 {
                self.reveal = None;
            }
            active = true;
        }

        match self.mode {
            Mode::Home => {
                for s in &mut self.home_spin {
                    *s *= (-dt * 1.9).exp();
                }
                active = !self.reduced_motion || self.home_spin.iter().any(|s| s.abs() > 0.01);
            }
            Mode::Globe => {} // já avançou, no tempo real
            Mode::Rail => {
                if self.rolling && !self.reduced_motion {
                    let half_turns = |a: f32| ((a + FRAC_PI_2) / PI).floor();
                    let before = half_turns(self.rail_angle);
                    self.rail_angle += dt * 15.0;
                    // Troca o número quando os dois discos estão de perfil.
                    if half_turns(self.rail_angle) != before {
                        self.rail_tile = (js_sys::Math::random() * 75.0) as u8 + 1;
                    }
                    active = true;
                }
            }
            Mode::Winner => active |= !self.reduced_motion,
        }
        active
    }

    /// Câmera que enquadra `half_w` x `half_h` em torno de `target`, qualquer que seja o formato.
    fn camera(&self, aspect: f32, target: V3, tilt: f32, half_w: f32, half_h: f32) -> (math::Mat4, V3) {
        Self::camera_at(aspect, target, tilt, half_w, half_h, self.yaw, self.pitch)
    }

    fn camera_at(
        aspect: f32,
        target: V3,
        tilt: f32,
        half_w: f32,
        half_h: f32,
        yaw: f32,
        pitch: f32,
    ) -> (math::Mat4, V3) {
        // Em telas largas, estreita a lente para as esferas das pontas não virarem ovos.
        let fov = 0.46f32.min(2.0 * (0.22 / aspect).atan());
        let dist = half_h.max(half_w / aspect) / (fov * 0.5).tan();
        let dir = rot_y(-yaw)
            .mul(rot_x(-(tilt + pitch)))
            .rotate(v3(0.0, 0.0, 1.0));
        let eye = target + dir * dist;
        let vp = mat_mul(
            &perspective(fov, aspect, (dist - 5.0).max(0.1), dist + 8.0),
            &look_at(eye, target),
        );
        (vp, eye)
    }

    fn compose(&self, aspect: f32) -> Frame {
        let mut frame = match self.mode {
            Mode::Home => self.compose_home(aspect),
            Mode::Globe => self.compose_globe(aspect),
            Mode::Rail => self.compose_rail(aspect),
            Mode::Winner => self.compose_winner(aspect),
        };
        frame.shadows &= self.quality > 0;
        frame
    }

    fn compose_home(&self, aspect: f32) -> Frame {
        let (view_proj, eye) = self.camera(aspect, v3(0.0, 0.5, 0.0), 0.16, 2.95, 0.82);
        let t = if self.reduced_motion { 10.0 } else { self.mode_time };
        let mut balls = Vec::with_capacity(5);
        for (i, letter) in ['B', 'I', 'N', 'G', 'O'].into_iter().enumerate() {
            // Cai, quica duas vezes e passa a flutuar de leve.
            let local = (t - i as f32 * 0.11).max(0.0);
            let drop = if local < 0.45 {
                2.6 * (1.0 - (local / 0.45).powi(2))
            } else if local < 0.8 {
                let u = (local - 0.45) / 0.35;
                0.42 * 4.0 * u * (1.0 - u)
            } else {
                0.0
            };
            let idle = if self.reduced_motion { 0.0 } else { smoothstep(0.8, 1.8, local) };
            let phase = t * 1.5 + i as f32 * 0.8;
            let pos = v3(
                (i as f32 - 2.0) * 1.14,
                0.5 + drop + idle * 0.07 * (1.0 + phase.sin()),
                0.0,
            );
            let sway = idle * 0.32 * (phase * 0.6).sin() + self.home_spin[i];
            let rot = rot_y(sway).mul(Quat::facing(eye - pos)).mul(rot_z(drop * 1.6));
            let [r, g, b] = letter_color(letter);
            balls.push(Instance {
                model: trs(pos, rot, uniform(0.5)),
                color: [r, g, b, 0.0],
                extra: [(TILE_LETTERS + i as u32) as f32, 1.0, 0.04, 0.0],
            });
        }
        Frame {
            view_proj,
            eye,
            batches: vec![Batch { mesh: SPHERE, instances: balls }],
            glass: None,
            ground: Some(part(V3::ZERO, Quat::IDENTITY, v3(4.6, 1.0, 1.8), [0.0; 4], 1.0)),
            shadow_center: v3(0.0, 0.5, 0.0),
            shadow_half: 3.2,
            shadows: true,
            light: TABLE_LIGHT,
            softbox: TABLE_SOFTBOX,
        }
    }

    fn compose_rail(&self, aspect: f32) -> Frame {
        let (view_proj, eye) = self.camera(aspect, V3::ZERO, 0.0, 1.06, 1.06);
        let facing = Quat::facing(eye);
        let (num, rot) = match (&self.reveal, self.rolling, self.drawn.last()) {
            (Some(r), _, _) => {
                let k = ease_out(r.t);
                let extra = rot_x((1.0 - k) * TAU);
                (Some(r.num), extra.mul(r.rot.nlerp(facing, k)))
            }
            (None, true, _) => (Some(self.rail_tile), rot_x(self.rail_angle)),
            (None, false, last) => (last.copied(), facing),
        };
        let ball = match num.filter(|n| *n <= 75) {
            Some(n) => ball_instance(n, V3::ZERO, rot, 1.0, 1.0),
            None => {
                let [r, g, b] = letter_color('?');
                Instance {
                    model: trs(V3::ZERO, rot, uniform(1.0)),
                    color: [r, g, b, 0.0],
                    extra: [TILE_UNKNOWN as f32, 1.0, 0.1, 0.0],
                }
            }
        };
        Frame {
            view_proj,
            eye,
            batches: vec![Batch { mesh: SPHERE, instances: vec![ball] }],
            glass: None,
            ground: None,
            shadow_center: V3::ZERO,
            shadow_half: 1.5,
            shadows: false,
            light: TABLE_LIGHT,
            softbox: TABLE_SOFTBOX,
        }
    }

    fn compose_globe(&self, aspect: f32) -> Frame {
        let (target, tilt, half_w, half_h) = GLOBE_VIEW;
        let (view_proj, eye) = self.camera(aspect, target, tilt, half_w, half_h);
        // As bolas sorteadas são objetos parados na bandeja: ficam viradas para quem olha de
        // frente, e não para a câmera, que pode ser girada com o dedo.
        let front = Self::camera_at(aspect, target, tilt, half_w, half_h, 0.0, 0.0).1;
        let mut balls = Vec::with_capacity(80);
        let (angle, mut wires) = (self.drum.as_ref().map_or(0.0, |d| d.angle), Vec::new());

        if let Some(d) = &self.drum {
            for b in &d.balls {
                let ao = 1.0 - (b.crowd * 0.075).min(0.5);
                balls.push(ball_instance(b.num, b.pos + DRUM_CENTER, b.rot, BALL_R, ao));
            }
        }

        // Bandeja: assim que a bola nova parte, todo mundo anda uma casa para a direita.
        let announced = |r: &Run| self.drawn.last() == Some(&r.num);
        let shift = self.run.as_ref().map_or(1.0, |r| ease_out(r.secs / 0.7));
        let first = usize::from(self.run.as_ref().is_some_and(|r| !announced(r)));
        for (k, &num) in self.drawn.iter().rev().take(HISTORY + 2).enumerate() {
            let i = k + first;
            if i == 0 && self.run.is_some() {
                continue;
            }
            let (p1, r1) = tray_slot(i);
            let (p0, r0) = tray_slot(i.saturating_sub(1));
            let pos = p0.lerp(p1, shift);
            let radius = r0 + (r1 - r0) * shift;
            // A que passa do fim da calha encolhe até sumir.
            let radius = if i > HISTORY { radius * (1.0 - shift) } else { radius };
            if radius < 0.01 {
                continue;
            }
            balls.push(ball_instance(num, pos, Quat::facing(front - pos), radius, 1.0));
        }
        if let Some((r, freed)) = self.run.as_ref().and_then(|r| Some((r, r.freed?))) {
            balls.push(self.running_ball(r, freed, front));
        }

        // Gaiola: meridianos passando pelo eixo e paralelos em volta dele.
        let spin = rot_x(angle);
        // Nenhum arame cruza o bico: os meridianos passam dos lados e o anel do meio é aberto.
        for k in 0..6 {
            let rot = spin.mul(rot_x((k as f32 + 0.5) * PI / 6.0)).mul(rot_y(FRAC_PI_2));
            wires.push(part(DRUM_CENTER, rot, uniform(1.025), BRASS, 0.25));
        }
        for x in [-0.55f32, 0.55] {
            let r = (1.0 - x * x).sqrt() * 1.025;
            wires.push(part(
                DRUM_CENTER + v3(x, 0.0, 0.0),
                Quat::IDENTITY,
                v3(r, r, r),
                BRASS,
                0.25,
            ));
        }
        let open_ring = part(
            DRUM_CENTER,
            spin.mul(rot_x(PI + NOZZLE_GAP * 0.5)),
            uniform(1.025),
            BRASS,
            0.25,
        );
        // O bico e a portinha são parte da gaiola: giram com ela.
        let on_cage = |p: V3| DRUM_CENTER + spin.rotate(p);
        let gate_y = -NOZZLE_AT - 0.108;
        let slide = self.gate * 0.33;

        let axle = rot_z(FRAC_PI_2);
        let crank_arm = spin.rotate(v3(0.0, -0.34, 0.0));
        let crank = v3(1.5, DRUM_CENTER.y, 0.0);
        let mut rods = vec![
            part(v3(-1.15, DRUM_CENTER.y, 0.0), axle, v3(0.045, 0.34, 0.045), BRASS, 0.2),
            part(v3(1.25, DRUM_CENTER.y, 0.0), axle, v3(0.045, 0.56, 0.045), BRASS, 0.2),
            part(v3(-1.03, DRUM_CENTER.y, 0.0), axle, v3(0.14, 0.05, 0.14), BRASS, 0.2),
            part(v3(1.03, DRUM_CENTER.y, 0.0), axle, v3(0.14, 0.05, 0.14), BRASS, 0.2),
            part(on_cage(v3(0.235 + slide, gate_y, 0.0)), spin.mul(axle), v3(0.016, 0.11, 0.016), BRASS, 0.2),
            part(crank + crank_arm * 0.5, spin, v3(0.035, 0.38, 0.035), BRASS, 0.2),
            part(crank + crank_arm + v3(0.08, 0.0, 0.0), axle, v3(0.065, 0.2, 0.065), WOOD, 0.3),
        ];

        for (p, rot) in self.track.ties() {
            rods.push(part(p, rot, v3(0.02, Track::TIE_LEN, 0.02), BRASS, 0.25));
        }
        for top in self.track.supports() {
            let mid = v3(top.x, top.y * 0.5, top.z);
            rods.push(part(mid, Quat::IDENTITY, v3(0.03, top.y, 0.03), BRASS, 0.25));
        }
        Frame {
            view_proj,
            eye,
            batches: vec![
                Batch { mesh: SPHERE, instances: balls },
                Batch { mesh: WIRE, instances: wires },
                Batch { mesh: ROD, instances: rods },
                Batch {
                    mesh: POST,
                    instances: [-1.24, 1.24]
                        .map(|x| {
                            part(v3(x, 0.0, 0.0), Quat::IDENTITY, v3(1.0, DRUM_CENTER.y, 1.0), BRASS, 0.2)
                        })
                        .to_vec(),
                },
                Batch {
                    mesh: DISC,
                    instances: vec![
                        part(v3(0.0, -0.16, 0.5), Quat::IDENTITY, v3(1.74, 0.16, 1.42), WOOD, 0.25),
                        part(on_cage(v3(slide, gate_y, 0.0)), spin, v3(0.19, 0.016, 0.19), BRASS, 0.3),
                        part(v3(0.0, -0.175, 0.5), Quat::IDENTITY, v3(1.77, 0.05, 1.45), BRASS, 0.3),
                    ],
                },
                Batch { mesh: OPEN_RING, instances: vec![open_ring] },
                Batch {
                    mesh: NOZZLE,
                    instances: vec![part(on_cage(v3(0.0, -NOZZLE_AT, 0.0)), spin, uniform(1.0), BRASS, 0.2)],
                },
                Batch {
                    mesh: TROUGH,
                    instances: vec![part(
                        v3(0.375, 0.255, TRAY_Z),
                        Quat::IDENTITY,
                        v3(1.82, 0.22, 0.22),
                        BRASS,
                        0.3,
                    )],
                },
                Batch {
                    mesh: RAIL,
                    instances: vec![part(V3::ZERO, Quat::IDENTITY, uniform(1.0), BRASS, 0.18)],
                },
                Batch {
                    mesh: CATCH_RING,
                    instances: vec![part(
                        v3(MOUTH.x, track::RING_Y, MOUTH.z),
                        rot_z(FRAC_PI_2),
                        uniform(track::RING_R),
                        BRASS,
                        0.2,
                    )],
                },
                Batch {
                    mesh: CUP_RING,
                    instances: vec![part(CUP, Quat::IDENTITY, uniform(1.0), BRASS, 0.2)],
                },
            ],
            glass: Some(part(DRUM_CENTER, Quat::IDENTITY, uniform(1.0), [1.0; 4], 0.0)),
            ground: Some(part(v3(0.0, -0.18, 0.5), Quat::IDENTITY, v3(2.6, 1.0, 2.35), [0.0; 4], 1.0)),
            shadow_center: v3(0.25, 1.05, 0.3),
            shadow_half: 3.1,
            shadows: true,
            light: TABLE_LIGHT,
            softbox: TABLE_SOFTBOX,
        }
    }

    /// Rola pelo trilho de lado, cai no copo e só então cresce e vira o número para a frente.
    fn running_ball(&self, r: &Run, (from, rot): (V3, Quat), front: V3) -> Instance {
        // Os primeiros centímetros corrigem de onde ela saiu de fato.
        let settle = smoothstep(0.0, 0.4, r.s);
        let pos = self.track.position(r.s) + (from - MOUTH) * (1.0 - settle);
        let rolling = rot.nlerp(self.track.rolling(r.s), settle);
        if r.shown <= 0.0 {
            return ball_instance(r.num, pos, rolling, BALL_R, 1.0);
        }
        let (rest, hero_r) = tray_slot(0);
        let k = ease_out(r.shown);
        let hop = 0.3 * 4.0 * r.shown * (1.0 - r.shown);
        ball_instance(
            r.num,
            pos.lerp(rest, k) + v3(0.0, hop, 0.0),
            rolling.nlerp(Quat::facing(front - rest), k),
            BALL_R + (hero_r - BALL_R) * k,
            1.0,
        )
    }

    fn compose_winner(&self, aspect: f32) -> Frame {
        let (view_proj, eye) = self.camera(aspect, v3(0.0, 0.98, 0.0), 0.2, 2.1, 1.32);
        let n = self.winning.len().max(1) as f32;
        let t = self.mode_time;
        let rise = if self.reduced_motion { 1.0 } else { ease_out(t / 0.9) };
        let balls = self
            .winning
            .iter()
            .enumerate()
            .map(|(i, &num)| {
                let a = i as f32 / n * TAU + t * if self.reduced_motion { 0.0 } else { 0.25 };
                let orbit = 1.5 * rise;
                let pos = v3(
                    a.sin() * orbit,
                    0.85 + 0.16 * (a * 2.0 + t).sin(),
                    a.cos() * orbit,
                );
                // Número para fora da órbita: aparece quando a bola passa pela frente.
                ball_instance(num, pos, rot_y(a), 0.27 * rise, 1.0)
            })
            .collect();
        let handle = |side: f32| {
            let rot = rot_y(FRAC_PI_2 * side).mul(rot_x(-0.25));
            part(v3(side * 0.6, 1.52, 0.0), rot, uniform(0.27), GOLD, 0.12)
        };
        Frame {
            view_proj,
            eye,
            batches: vec![
                Batch { mesh: SPHERE, instances: balls },
                Batch {
                    mesh: TROPHY,
                    instances: vec![part(V3::ZERO, Quat::IDENTITY, uniform(1.0), GOLD, 0.1)],
                },
                Batch { mesh: HANDLE, instances: vec![handle(1.0), handle(-1.0)] },
                Batch {
                    mesh: DISC,
                    instances: vec![
                        part(V3::ZERO, Quat::IDENTITY, v3(0.56, 0.16, 0.56), WOOD, 0.25),
                        part(v3(0.0, 0.16, 0.0), Quat::IDENTITY, v3(0.46, 0.13, 0.46), WOOD, 0.25),
                    ],
                },
            ],
            glass: None,
            ground: Some(part(V3::ZERO, Quat::IDENTITY, v3(3.0, 1.0, 3.0), [0.0; 4], 1.0)),
            shadow_center: v3(0.0, 0.9, 0.0),
            shadow_half: 2.3,
            shadows: true,
            light: TABLE_LIGHT,
            softbox: TABLE_SOFTBOX,
        }
    }

    fn frame(&mut self, ts: f64) -> bool {
        if !self.canvas.is_connected() || self.renderer.is_none() {
            self.last_ts = 0.0;
            return false;
        }
        let raw_dt = if self.last_ts > 0.0 { (ts - self.last_ts) as f32 / 1000.0 } else { 1.0 / 60.0 };
        self.last_ts = ts;
        self.adapt_quality(raw_dt);
        let active = self.update(raw_dt.clamp(0.001, 0.25));

        let (css_w, css_h) = (self.canvas.client_width(), self.canvas.client_height());
        if css_w < 2 || css_h < 2 {
            return active;
        }
        let dpr = web_sys::window().map_or(1.0, |w| w.device_pixel_ratio());
        let scale = dpr.min(if self.quality == 2 { 2.0 } else { 1.0 });
        let (w, h) = ((css_w as f64 * scale) as u32, (css_h as f64 * scale) as u32);
        if self.canvas.width() != w || self.canvas.height() != h {
            self.canvas.set_width(w);
            self.canvas.set_height(h);
        }
        let frame = self.compose(w as f32 / h as f32);
        if let Some(r) = &self.renderer {
            r.render(&frame, w as i32, h as i32, SPHERE, GROUND);
        }
        if !active {
            self.last_ts = 0.0;
        }
        active
    }

    /// Aparelho que não segura ~28 quadros por segundo perde primeiro resolução, depois sombras.
    fn adapt_quality(&mut self, dt: f32) {
        // Lacunas longas são aba de fundo ou o navegador ocupado, não a GPU.
        if dt > 0.25 {
            return;
        }
        self.slow_frames = if dt > 0.036 {
            self.slow_frames + 1.0
        } else {
            (self.slow_frames - 0.5).max(0.0)
        };
        if self.slow_frames > 24.0 && self.quality > 0 {
            self.quality -= 1;
            self.slow_frames = 0.0;
        }
    }

    /// Radianos de giro por pixel arrastado, se `(x, y)` estiver sobre o globo ou a manivela.
    fn grip(&self, x: f32, y: f32) -> Option<f32> {
        if self.mode != Mode::Globe {
            return None;
        }
        let (w, h) = (self.canvas.client_width() as f32, self.canvas.client_height() as f32);
        if w < 2.0 || h < 2.0 {
            return None;
        }
        let (target, tilt, half_w, half_h) = GLOBE_VIEW;
        let m = Self::camera_at(w / h, target, tilt, half_w, half_h, 0.0, 0.0).0;
        let pixel = |p: V3| {
            let row = |r: usize| m[r] * p.x + m[4 + r] * p.y + m[8 + r] * p.z + m[12 + r];
            ((row(0) / row(3) + 1.0) * 0.5 * w, (1.0 - row(1) / row(3)) * 0.5 * h)
        };
        let (cx, cy) = pixel(DRUM_CENTER);
        let radius = pixel(DRUM_CENTER + v3(1.0, 0.0, 0.0)).0 - cx;
        let on_globe = (x - cx).hypot(y - cy) < radius * 1.2;
        let on_crank = (1.0..1.9).contains(&((x - cx) / radius)) && (y - cy).abs() < radius * 0.6;
        // Com a mão na frente do globo, a superfície anda junto com o dedo.
        (on_globe || on_crank).then_some(1.0 / radius)
    }

    fn pointer_down(&mut self, pointer: i32, (x, y): (f32, f32), at: (f32, f32), now: f64) {
        if self.mode == Mode::Home {
            let w = self.canvas.client_width().max(1) as f32;
            let aspect = w / self.canvas.client_height().max(1) as f32;
            let half = 2.95f32.max(0.82 * aspect);
            let i = ((x / w * 2.0 - 1.0) * half / 1.14 + 2.0).round();
            if (0.0..5.0).contains(&i) {
                self.home_spin[i as usize] += TAU * 2.0;
            }
        } else if self.mode != Mode::Rail && self.dragging.is_none() {
            // Durante o sorteio o globo não é de ninguém.
            let free = !self.rolling && self.run.is_none();
            let kind = match self.grip(x, y).filter(|_| free) {
                Some(rate) => DragKind::Undecided(rate),
                None => DragKind::Look,
            };
            self.dragging = Some(Drag { pointer, at, kind, trail: vec![(now, at.1)] });
        }
    }

    fn pointer_move(&mut self, pointer: i32, (x, y): (f32, f32), now: f64) -> bool {
        let Some(drag) = self.dragging.as_mut().filter(|d| d.pointer == pointer) else {
            return false;
        };
        let (dx, dy) = (x - drag.at.0, y - drag.at.1);
        drag.track(now, y);
        if let DragKind::Undecided(rate) = drag.kind {
            if dx.hypot(dy) < 6.0 {
                return false;
            }
            drag.kind = if dy.abs() >= dx.abs() * 0.8 {
                if let Some(d) = self.drum.as_mut() {
                    d.grab();
                }
                DragKind::Spin(rate, 0.0)
            } else {
                DragKind::Look
            };
        }
        drag.at = (x, y);
        if let DragKind::Spin(rate, swept) = &mut drag.kind {
            *swept += dy * *rate;
            if let Some(d) = self.drum.as_mut() {
                d.drag(dy * *rate);
            }
        } else {
            self.yaw += dx * 0.011;
            self.pitch = (self.pitch + dy * 0.006).clamp(-0.25, 0.75);
        }
        true
    }

    /// Fim do gesto. `true` quando o globo foi solto com impulso de sorteio.
    fn pointer_up(&mut self, pointer: i32, now: f64) -> bool {
        let Some(drag) = self.dragging.take_if(|d| d.pointer == pointer) else {
            return false;
        };
        let pace = drag.speed(now);
        let (DragKind::Spin(rate, swept), Some(drum)) = (drag.kind, self.drum.as_mut()) else {
            return false;
        };
        let speed = pace * rate;
        drum.release(speed);
        swept.abs() > THROW_SWEEP && speed.abs() > THROW_SPEED && speed * swept > 0.0
    }
}

fn with_scene<R>(f: impl FnOnce(&mut Scene) -> R) -> Option<R> {
    SCENE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Cria a cena na primeira chamada. `false` quando o aparelho não tem WebGL2
/// ou enquanto o contexto estiver perdido.
pub fn available() -> bool {
    if !TRIED.replace(true) {
        let scene = Scene::new();
        if let Some(s) = &scene {
            install_listeners(&s.canvas);
        }
        SCENE.with(|cell| *cell.borrow_mut() = scene);
    }
    with_scene(|s| s.renderer.is_some()).unwrap_or(false)
}

pub fn slot_html(mode: Mode) -> String {
    let cls = match mode {
        Mode::Home => "scene-home",
        Mode::Globe => "scene-globe",
        Mode::Rail => "scene-rail",
        Mode::Winner => "scene-winner",
    };
    format!(r#"<div id="scene-slot" class="scene-slot {cls}"></div>"#)
}

/// Recoloca o canvas na tela recém-renderizada e atualiza a cena com o estado do jogo.
pub fn attach(input: SceneInput) {
    let Some(slot) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("scene-slot"))
    else {
        return;
    };
    with_scene(|s| {
        let _ = slot.append_child(&s.canvas);
        s.apply(input);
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
                if with_scene(|s| s.frame(ts)).unwrap_or(false) {
                    request_frame();
                }
            }) as Box<dyn FnMut(f64)>)
        });
        if let Some(w) = web_sys::window() {
            let _ = w.request_animation_frame(cb.as_ref().unchecked_ref());
        }
    });
}

fn client(e: &PointerEvent) -> (f32, f32) {
    (e.client_x() as f32, e.client_y() as f32)
}

/// O canvas é o mesmo durante toda a vida da página, então estes ouvintes nunca são removidos.
fn install_listeners(canvas: &HtmlCanvasElement) {
    let on = |name: &str, f: Box<dyn FnMut(web_sys::Event)>| {
        let cb = Closure::wrap(f);
        let _ = canvas.add_event_listener_with_callback(name, cb.as_ref().unchecked_ref());
        cb.forget();
    };
    on("pointerdown", Box::new(move |e| {
        let Ok(e) = e.dyn_into::<PointerEvent>() else { return };
        let local = (e.offset_x() as f32, e.offset_y() as f32);
        with_scene(|s| s.pointer_down(e.pointer_id(), local, client(&e), e.time_stamp()));
        request_frame();
    }));
    // Com um dedo no globo a página não rola; no resto da cena ela continua rolando.
    let target = canvas.clone();
    on("touchstart", Box::new(move |e| {
        let Some(touches) = e.dyn_ref::<web_sys::TouchEvent>().map(|t| t.touches()) else { return };
        let Some(touch) = touches.get(0).filter(|_| touches.length() == 1) else { return };
        let rect = target.get_bounding_client_rect();
        let x = touch.client_x() as f32 - rect.left() as f32;
        let y = touch.client_y() as f32 - rect.top() as f32;
        if with_scene(|s| s.grip(x, y).is_some()).unwrap_or(false) {
            e.prevent_default();
        }
    }));

    // Na janela, e não no canvas: uma mensagem da rede pode redesenhar a tela no meio do gesto.
    let Some(window) = web_sys::window() else { return };
    let on_window = |name: &str, f: Box<dyn FnMut(PointerEvent)>| {
        let cb = Closure::wrap(f);
        let _ = window.add_event_listener_with_callback(name, cb.as_ref().unchecked_ref());
        cb.forget();
    };
    on_window("pointermove", Box::new(|e| {
        if with_scene(|s| s.pointer_move(e.pointer_id(), client(&e), e.time_stamp())).unwrap_or(false) {
            request_frame();
        }
    }));
    on_window("pointerup", Box::new(|e| {
        if with_scene(|s| s.pointer_up(e.pointer_id(), e.time_stamp())).unwrap_or(false) {
            crate::app::with_app(|app| app.draw_number());
        }
        request_frame();
    }));
    on_window("pointercancel", Box::new(|e| {
        with_scene(|s| s.pointer_up(e.pointer_id(), e.time_stamp()));
        request_frame();
    }));

    // Celulares descartam o contexto WebGL de abas em segundo plano.
    on("webglcontextlost", Box::new(|e| {
        e.prevent_default();
        with_scene(|s| s.renderer = None);
        crate::app::render_now();
    }));
    let target = canvas.clone();
    on("webglcontextrestored", Box::new(move |_| {
        let renderer = Renderer::new(&target, &build_meshes()).ok();
        with_scene(|s| s.renderer = renderer);
        crate::app::render_now();
    }));

    on_fonts_ready(|| {
        with_scene(|s| s.renderer.as_ref().map(|r| r.paint_atlas()));
        request_frame();
    });
}

/// Os números são pintados com a fonte do sistema até a fonte da página chegar.
fn on_fonts_ready(repaint: impl FnOnce() + 'static) {
    let ready = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.fonts().ready().ok());
    let Some(ready) = ready else { return };
    let then = js_sys::Reflect::get(&ready, &JsValue::from_str("then"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
    if let Some(then) = then {
        let cb = Closure::once_into_js(move |_: JsValue| repaint());
        let _ = then.call1(&ready, &cb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throw_speed_survives_sparse_samples_and_ignores_a_stopped_finger() {
        let gesture = |samples: &[(f64, f32)], up: f64| {
            let mut d = Drag { pointer: 1, at: (0.0, 0.0), kind: DragKind::Look, trail: vec![(0.0, 0.0)] };
            samples.iter().for_each(|&(t, y)| d.track(t, y));
            d.speed(up)
        };
        // Tela a 8 quadros por segundo.
        assert!((gesture(&[(125.0, 60.0), (220.0, 110.0)], 225.0) - 500.0).abs() < 30.0);
        // Peteleco com um único movimento.
        assert!((gesture(&[(60.0, -48.0)], 70.0) + 800.0).abs() < 1.0);
        // Começou devagar e terminou rápido: vale o fim.
        assert!(gesture(&[(500.0, 10.0), (560.0, 15.0), (620.0, 60.0), (660.0, 100.0)], 665.0) > 500.0);
        assert_eq!(gesture(&[(60.0, 80.0)], 400.0), 0.0);
    }

    #[test]
    fn nozzle_stays_in_frame_all_the_way_around() {
        let (target, tilt, half_w, half_h) = GLOBE_VIEW;
        let m = Scene::camera_at(1.0, target, tilt, half_w, half_h, 0.0, 0.0).0;
        for k in 0..720 {
            let spin = rot_x(k as f32 * TAU / 720.0);
            for z in [-0.235f32, 0.235] {
                let p = DRUM_CENTER + spin.rotate(v3(0.0, -NOZZLE_AT - 0.17, z));
                let row = |r: usize| m[r] * p.x + m[4 + r] * p.y + m[8 + r] * p.z + m[12 + r];
                assert!((row(1) / row(3)).abs() < 0.99, "bico cortado em {k}");
            }
        }
    }
}
