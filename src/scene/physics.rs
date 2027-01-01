//! Física das bolas dentro do globo: esferas rígidas com atrito e rotação em um tambor girando.

use super::math::{v3, Quat, V3};
use std::f32::consts::TAU;

/// Raio das bolas, com o globo de raio 1.
pub const BALL_R: f32 = 0.158;
const STEP: f32 = 1.0 / 120.0;
const GRAVITY: f32 = 7.5;
const RESTITUTION: f32 = 0.32;
const FRICTION: f32 = 0.35;
/// Passos com o globo parado até congelar a simulação (2,5s).
const REST_STEPS: u32 = 300;
/// Velocidade de cruzeiro do globo, em rad/s; o valor exato fecha voltas inteiras.
/// Positiva: o bico sai por trás, sobe e desce pela frente, de cima para baixo.
const SPIN_SPEED: f32 = 4.2;
/// Limite do giro na mão e do embalo que um sorteio herda dela.
const HAND_MAX: f32 = 11.0;
const THROW_MAX: f32 = 7.0;
const SPIN_UP: f32 = 0.35;
const BRAKE: f32 = 0.6;

#[derive(Debug, Clone)]
pub struct Ball {
    pub num: u8,
    pub pos: V3,
    pub vel: V3,
    pub rot: Quat,
    pub ang: V3,
    /// Quantas bolas há em volta, suavizado; escurece as do meio do monte.
    pub crowd: f32,
}

/// Giro planejado do começo ao fim, para o bico parar sempre para baixo na hora marcada.
struct Turn {
    from: f32,
    /// Velocidade que o globo já trazia.
    initial: f32,
    cruise: f32,
    secs: f32,
    t: f32,
}

impl Turn {
    /// Ângulo percorrido: arranca, mantém a velocidade e freia, tudo sem trancos.
    fn swept(&self) -> f32 {
        // Integral de smoothstep.
        let ramp = |x: f32| x * x * x * (1.0 - 0.5 * x);
        let t = self.t.clamp(0.0, self.secs);
        let up = (t / SPIN_UP).min(1.0);
        let brake = ((t - (self.secs - BRAKE)) / BRAKE).max(0.0);
        let time = SPIN_UP * ramp(up) + (t - SPIN_UP).max(0.0) - BRAKE * ramp(brake);
        self.initial * SPIN_UP * (up - ramp(up)) + self.cruise * time
    }
}

pub struct Drum {
    pub balls: Vec<Ball>,
    /// Ângulo do globo em torno do eixo horizontal X.
    pub angle: f32,
    pub omega: f32,
    turn: Option<Turn>,
    /// Ângulo pedido pela mão que segura o globo.
    held: Option<f32>,
    /// Bola a caminho da boca do globo, no fundo.
    pub leaving: Option<u8>,
    acc: f32,
    /// Tempo real ainda não repassado ao giro, e quanto cabe a cada passo.
    unspent: f32,
    turn_dt: f32,
    rest_steps: u32,
    rng: u32,
}

impl Drum {
    pub fn new(seed: u32) -> Self {
        Self {
            balls: Vec::new(),
            angle: 0.0,
            omega: 0.0,
            turn: None,
            held: None,
            leaving: None,
            acc: 0.0,
            unspent: 0.0,
            turn_dt: STEP,
            rest_steps: 0,
            rng: seed | 1,
        }
    }

    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / 16_777_216.0
    }

    fn rand_dir(&mut self) -> V3 {
        v3(self.rand() - 0.5, self.rand() - 0.5, self.rand() - 0.5).normalized()
    }

    /// Deixa no globo exatamente as bolas que ainda não saíram.
    pub fn set_remaining(&mut self, drawn: &[u8]) {
        let before = self.balls.len();
        self.balls.retain(|b| !drawn.contains(&b.num));
        for num in (1..=75u8).filter(|n| !drawn.contains(n)) {
            if self.balls.iter().any(|b| b.num == num) {
                continue;
            }
            let pos = self.rand_dir() * (self.rand().cbrt() * (1.0 - BALL_R));
            let rot = Quat::axis_angle(self.rand_dir(), self.rand() * std::f32::consts::TAU);
            self.balls.push(Ball {
                num,
                pos,
                vel: V3::ZERO,
                rot,
                ang: V3::ZERO,
                crowd: 4.0,
            });
        }
        if self.balls.len() != before {
            self.rest_steps = 0;
        }
    }

    pub fn take(&mut self, num: u8) -> Option<Ball> {
        let i = self.balls.iter().position(|b| b.num == num)?;
        self.rest_steps = 0;
        self.leaving = None;
        Some(self.balls.swap_remove(i))
    }

    pub fn is_calm(&self) -> bool {
        self.is_parked() && self.leaving.is_none() && self.omega.abs() < 0.01 && self.rest_steps > REST_STEPS
    }

    /// Assenta as bolas instantaneamente, para a cena já abrir arrumada.
    pub fn settle(&mut self) {
        for _ in 0..=REST_STEPS {
            self.step();
        }
    }

    /// Gira o globo de modo que ele pare, com o bico para baixo, daqui a `secs`.
    /// Se ele já vinha girando, segue no mesmo sentido e com o mesmo embalo.
    pub fn turn_for(&mut self, secs: f32) {
        // Quem abre a tela no finzinho do giro já encontra o bico no lugar.
        if secs < SPIN_UP + BRAKE + 0.1 {
            return;
        }
        let thrown = self.omega.abs() > 1.0;
        let speed = if thrown {
            self.omega.signum() * self.omega.abs().clamp(SPIN_SPEED.abs(), THROW_MAX)
        } else {
            SPIN_SPEED
        };
        self.plan(secs, speed);
    }

    fn plan(&mut self, secs: f32, speed: f32) {
        let time = secs - (SPIN_UP + BRAKE) * 0.5;
        let carried = self.angle + self.omega * SPIN_UP * 0.5;
        let stop = ((carried + speed * time) / TAU).round() * TAU;
        self.held = None;
        self.turn = Some(Turn {
            from: self.angle,
            initial: self.omega,
            cruise: (stop - carried) / time,
            secs,
            t: 0.0,
        });
        self.rest_steps = 0;
    }

    /// A mão segura o globo onde ele estiver, mesmo girando.
    pub fn grab(&mut self) {
        self.turn = None;
        self.held = Some(self.angle);
        self.rest_steps = 0;
    }

    /// A mão andou `delta` radianos; o globo vai atrás.
    pub fn drag(&mut self, delta: f32) {
        if let Some(target) = self.held.as_mut() {
            *target += delta;
        }
    }

    /// Solta o globo na velocidade da mão: ele segue no embalo e para com o bico para baixo.
    pub fn release(&mut self, speed: f32) {
        if self.held.is_some() {
            self.omega = speed.clamp(-HAND_MAX, HAND_MAX);
            let tilt = (self.angle - (self.angle / TAU).round() * TAU).abs();
            self.plan(1.0 + self.omega.abs() * 0.2 + tilt * 0.35, self.omega * 0.5);
        }
    }

    /// Parado, com o bico para baixo.
    pub fn is_parked(&self) -> bool {
        self.turn.is_none() && self.held.is_none()
    }

    pub fn advance(&mut self, dt: f32) {
        self.unspent += dt;
        // Aparelho lento perde tempo simulado em vez de entrar em espiral...
        self.acc = (self.acc + dt).min(STEP * 5.0);
        let steps = (self.acc / STEP) as u32;
        if steps == 0 {
            return;
        }
        // ...mas o giro segue o relógio, senão o bico pararia atrasado.
        self.turn_dt = self.unspent / steps as f32;
        self.unspent = 0.0;
        self.acc -= steps as f32 * STEP;
        for _ in 0..steps {
            self.step();
        }
    }

    fn step(&mut self) {
        self.omega = 0.0;
        if let Some(target) = self.held {
            let follow = (1.0 - (-self.turn_dt * 30.0).exp()) / self.turn_dt;
            self.omega = ((target - self.angle) * follow).clamp(-HAND_MAX, HAND_MAX);
            self.angle += self.omega * self.turn_dt;
        } else if let Some(turn) = self.turn.as_mut() {
            turn.t += self.turn_dt;
            let angle = turn.from + turn.swept();
            let done = turn.t >= turn.secs;
            self.omega = (angle - self.angle) / self.turn_dt;
            self.angle = angle;
            if done {
                self.turn = None;
                self.angle = 0.0;
                self.omega = 0.0;
            }
        }
        let cage_w = v3(self.omega, 0.0, 0.0);

        // Com o globo parado o atrito cresce aos poucos: sem isso o monte treme para sempre
        // e a cena nunca para de gastar bateria.
        let rest_secs = self.rest_steps as f32 * STEP;
        let drag = ((rest_secs - 0.8) * 0.04).clamp(0.0, 0.25);
        for b in &mut self.balls {
            b.vel.y -= GRAVITY * STEP;
            b.vel = b.vel * (0.9985 - drag);
            b.ang = b.ang * (0.995 - drag);
        }

        let n = self.balls.len();
        let mut contacts = [0u8; 75];
        for i in 0..n {
            for j in (i + 1)..n {
                let d = self.balls[j].pos - self.balls[i].pos;
                let d2 = d.dot(d);
                if d2 >= 4.0 * BALL_R * BALL_R {
                    continue;
                }
                contacts[i] += 1;
                contacts[j] += 1;
                let dist = d2.sqrt().max(1e-5);
                let normal = d * (1.0 / dist);
                let (left, right) = self.balls.split_at_mut(j);
                let (a, b) = (&mut left[i], &mut right[0]);

                // A sorteada abre caminho: as outras é que se afastam.
                if let Some(num) = self.leaving.filter(|&l| l == a.num || l == b.num) {
                    let away = normal * (2.0 * BALL_R - dist);
                    let (other, away) = if num == a.num { (b, away) } else { (a, -away) };
                    other.pos += away * 0.5;
                    other.vel += away * 4.0;
                    continue;
                }

                let push = normal * ((2.0 * BALL_R - dist) * 0.4);
                a.pos -= push;
                b.pos += push;

                let rel = b.vel - a.vel - (a.ang + b.ang).cross(normal) * BALL_R;
                let vn = rel.dot(normal);
                if vn < 0.0 {
                    let bounce = if vn < -0.5 { RESTITUTION } else { 0.0 };
                    let jn = -(1.0 + bounce) * vn * 0.5;
                    let tangent = rel - normal * vn;
                    let speed = tangent.len();
                    let jt = if speed > 1e-4 {
                        // 2/7: impulso que zera o deslizamento de uma esfera maciça.
                        tangent * (-(speed * 0.5 * 2.0 / 7.0).min(FRICTION * jn) / speed)
                    } else {
                        V3::ZERO
                    };
                    let imp = normal * jn + jt;
                    a.vel -= imp;
                    b.vel += imp;
                    let torque = normal.cross(jt) * (2.5 / BALL_R);
                    // Mesmo sinal nos dois: o braço e a força se invertem juntos.
                    a.ang -= torque;
                    b.ang -= torque;
                }
            }
        }

        let limit = 1.0 - BALL_R;
        let stirring = self.omega > 1.5;
        for i in 0..n {
            let kick = if stirring { self.rand() } else { 1.0 };
            let side = if stirring { self.rand() - 0.5 } else { 0.0 };
            let b = &mut self.balls[i];
            if self.leaving == Some(b.num) {
                let wanted = (v3(0.0, BALL_R - 1.0, 0.0) - b.pos) * 10.0;
                b.vel = b.vel.lerp(wanted, 0.2);
            }
            b.pos += b.vel * STEP;
            let r = b.pos.len();
            if r > limit {
                let out = b.pos * (1.0 / r);
                b.pos = out * limit;
                let contact = out * BALL_R;
                let rel = b.vel + b.ang.cross(contact) - cage_w.cross(out);
                let vn = rel.dot(out);
                if vn > 0.0 {
                    let bounce = if vn > 0.5 { RESTITUTION } else { 0.0 };
                    let jn = (1.0 + bounce) * vn;
                    let tangent = rel - out * vn;
                    let speed = tangent.len();
                    let jt = if speed > 1e-4 {
                        tangent * (-(speed * 2.0 / 7.0).min(0.9 * jn + 0.01) / speed)
                    } else {
                        V3::ZERO
                    };
                    b.vel += jt - out * jn;
                    b.ang += contact.cross(jt) * (2.5 / (BALL_R * BALL_R));
                }
                // As varetas do globo funcionam como pás e jogam algumas bolas para o alto.
                if kick < 0.035 && b.pos.y < 0.1 {
                    b.vel = b.vel * 0.3 - out * (2.4 + kick * 40.0) + v3(side * 2.5, 1.6, 0.0);
                }
            }
            b.rot = b.rot.spin(b.ang, STEP);
            b.crowd += (contacts[i] as f32 - b.crowd) * 0.08;
        }
        if self.is_parked() {
            self.rest_steps += 1;
        } else {
            self.rest_steps = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_contained(d: &Drum) {
        for b in &d.balls {
            assert!(b.pos.len() <= 1.0 - BALL_R + 0.06, "bola {} fugiu: {:?}", b.num, b.pos);
            assert!(b.vel.len() < 12.0, "bola {} explodiu: {:?}", b.num, b.vel);
        }
    }

    #[test]
    fn balls_settle_at_the_bottom_and_the_scene_can_sleep() {
        let mut d = Drum::new(7);
        d.set_remaining(&[]);
        assert_eq!(d.balls.len(), 75);
        d.settle();
        assert_contained(&d);
        assert!(d.is_calm(), "nunca dorme");
        // Ao congelar já não pode haver movimento visível (deslocamento em 0,1s).
        let before: Vec<_> = d.balls.iter().map(|b| b.pos).collect();
        (0..12).for_each(|_| d.step());
        let moved = d
            .balls
            .iter()
            .zip(&before)
            .map(|(b, p)| (b.pos - *p).len())
            .fold(0.0, f32::max);
        assert!(moved < 0.012, "congelou em movimento: {moved}");
        let mean_y = d.balls.iter().map(|b| b.pos.y).sum::<f32>() / 75.0;
        assert!(mean_y < -0.2, "média {mean_y}");
    }

    #[test]
    fn spinning_tosses_the_balls_without_leaking() {
        let mut d = Drum::new(99);
        d.set_remaining(&[]);
        d.settle();
        d.turn_for(3.0);
        let mut highest = -1.0f32;
        for _ in 0..350 {
            d.step();
            assert_contained(&d);
            highest = d.balls.iter().fold(highest, |h, b| h.max(b.pos.y));
        }
        assert!(highest > 0.5, "só chegou a {highest}");
        assert!(!d.is_calm());
    }

    #[test]
    fn nozzle_always_stops_facing_down_on_time() {
        for secs in [1.75f32, 2.1, 2.55, 4.0] {
            let mut d = Drum::new(5);
            d.set_remaining(&[]);
            d.turn_for(secs);
            let (mut last, mut fastest) = (0.0, 0.0f32);
            let steps = (secs / STEP) as u32;
            for i in 0..=steps + 1 {
                assert!(i < steps - 1 || d.omega.abs() < 0.1, "ainda gira no fim");
                d.step();
                assert!(d.omega >= -1e-3, "girou ao contrário");
                fastest = fastest.max(d.omega.abs());
                assert!((d.omega - last).abs() < 0.35, "tranco em {secs}s");
                last = d.omega;
            }
            assert!(d.is_parked() && d.angle == 0.0);
            assert!((2.8..5.3).contains(&fastest), "{fastest} rad/s em {secs}s");
        }
        // Em aparelho a 10 quadros por segundo também chega na hora.
        let mut d = Drum::new(5);
        d.turn_for(2.0);
        (0..21).for_each(|_| d.advance(0.1));
        assert!(d.is_parked());
    }

    #[test]
    fn globe_follows_the_hand_and_still_parks_after_release() {
        for (speed, secs) in [(6.0f32, 0.4f32), (-9.0, 0.3), (1.2, 1.5), (30.0, 0.5), (-2.0, 1.6)] {
            let mut d = Drum::new(8);
            d.set_remaining(&[]);
            d.grab();
            for _ in 0..(secs / STEP) as u32 {
                d.drag(speed * STEP);
                d.step();
                assert_contained(&d);
            }
            assert!(!d.is_parked() && d.omega * speed > 0.0);
            let thrown = d.omega;
            d.release(thrown);
            let mut steps = 0;
            let mut last = thrown;
            while !d.is_parked() {
                d.step();
                assert_contained(&d);
                assert!((d.omega - last).abs() < 0.7, "tranco ao soltar");
                last = d.omega;
                steps += 1;
            }
            assert!(d.angle == 0.0 && steps as f32 * STEP < 4.6, "{} s", steps as f32 * STEP);
        }
    }

    #[test]
    fn draw_keeps_the_direction_of_the_throw() {
        for dir in [-1.0f32, 1.0] {
            let mut d = Drum::new(8);
            d.grab();
            for _ in 0..30 {
                d.drag(dir * 8.0 * STEP);
                d.step();
            }
            d.release(dir * 8.0);
            d.turn_for(1.8);
            for _ in 0..(1.8 / STEP) as u32 - 2 {
                d.step();
                assert!(d.omega * dir > -1e-3, "mudou de sentido");
            }
            (0..4).for_each(|_| d.step());
            assert!(d.is_parked());
        }
    }

    #[test]
    fn leaving_ball_reaches_the_mouth_through_the_pile() {
        let mut d = Drum::new(21);
        d.set_remaining(&[]);
        d.turn_for(1.8);
        (0..200).for_each(|_| d.step());
        for num in [1, 30, 75] {
            d.leaving = Some(num);
            for _ in 0..(super::super::PULL_SECS / STEP) as u32 {
                d.step();
                assert_contained(&d);
            }
            let b = d.take(num).expect("ainda está no globo");
            let off = (b.pos - v3(0.0, BALL_R - 1.0, 0.0)).len();
            assert!(off < 0.1, "bola {num} parou a {off} da boca");
            assert!(d.leaving.is_none());
        }
    }

    #[test]
    fn drawn_ball_leaves_and_new_round_refills() {
        let mut d = Drum::new(3);
        d.set_remaining(&[7, 12]);
        assert_eq!(d.balls.len(), 73);
        assert_eq!(d.take(40).map(|b| b.num), Some(40));
        assert!(d.take(40).is_none());
        d.set_remaining(&[]);
        assert_eq!(d.balls.len(), 75);
    }
}
