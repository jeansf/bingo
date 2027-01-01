//! O trilho: da boca do globo até o copo, em espiral. A bola é uma conta num fio, puxada
//! pela gravidade, e a malha dos dois fios de latão sai do mesmo caminho que ela percorre.

use super::math::{smoothstep, v3, Quat, V3};
use super::mesh::{self, Mesh};
use super::physics::BALL_R;

/// Mais forte que a do globo, que mistura em câmera lenta para se ver cada bola.
const GRAVITY: f32 = 24.0;
const DRAG: f32 = 0.55;
const SPACING: f32 = 0.03;
const TUBE_R: f32 = 0.029;
/// Meia distância entre os fios.
const GAUGE: f32 = 0.105;
/// Raio da curva que recebe a bola em queda e a deita no trilho.
const SCOOP: f32 = 0.2;
/// Aro centrado embaixo do bico, por onde a bola entra: altura e raio.
pub const RING_Y: f32 = 0.95;
pub const RING_R: f32 = 0.25;
/// Altura da bola em que os fios começam e terminam de se abrir até o aro.
const FLARE: (f32, f32) = (0.85, 0.98);

pub struct Track {
    points: Vec<V3>,
    /// Direção horizontal do movimento em cada ponto.
    headings: Vec<V3>,
    /// Trecho com fios: antes é queda livre pelo bico, depois é o salto para o copo.
    railed: (usize, usize),
}

impl Track {
    /// `mouth` é a boca do globo e `cup` o centro da bola já dentro do copo.
    pub fn new(mouth: V3, cup: V3) -> Self {
        const TOP: f32 = 0.83;
        const LOW: f32 = 0.5;
        const RADIUS: f32 = 0.88;
        const TURN: (f32, f32) = (300.0, 18.0);
        let mut raw = vec![mouth];
        // Sai do eixo do bico para a esquerda, passa por trás, volta pela direita e cruza a frente.
        for i in 0..=480 {
            let u = i as f32 / 480.0;
            let a = (TURN.0 + (TURN.1 - TURN.0) * u).to_radians();
            let r = RADIUS * smoothstep(0.0, 0.3, u);
            // Um quarto de círculo: a queda reta vira rolagem sem quina.
            let away = (SCOOP - r).max(0.0);
            let scoop = SCOOP - (SCOOP * SCOOP - away * away).sqrt();
            let y = TOP + (LOW - TOP) * (0.35 * u.sqrt() + 0.65 * u) + scoop;
            raw.push(v3(mouth.x + a.sin() * r, y, mouth.z + a.cos() * r));
        }
        let bend = *raw.last().unwrap_or(&mouth);
        let flat = v3(cup.x - bend.x, 0.0, cup.z - bend.z);
        let lip = v3(cup.x, LOW - 0.07, cup.z) - flat.normalized() * 0.4;
        for i in 1..=30 {
            raw.push(bend.lerp(lip, i as f32 / 30.0));
        }
        let mut points = resample(&raw);
        for _ in 0..14 {
            // A queda e a curva de entrada já são suaves, e têm de ficar no eixo do bico.
            for i in 1..points.len() - 1 {
                if points[i].y > TOP {
                    continue;
                }
                points[i] = (points[i - 1] + points[i] * 2.0 + points[i + 1]) * 0.25;
            }
        }
        let lip_at = points.len() - 1;
        for i in 1..=16 {
            let u = i as f32 / 16.0;
            let p = lip.lerp(v3(cup.x, lip.y, cup.z), u);
            points.push(v3(p.x, lip.y + (cup.y - lip.y) * u * u, p.z));
        }
        let points = resample(&points);
        let lip_at = (0..points.len())
            .min_by(|&a, &b| (points[a] - lip).len().total_cmp(&(points[b] - lip).len()))
            .unwrap_or(lip_at);

        let n = points.len();
        let tangent = |i: usize| (points[(i + 1).min(n - 1)] - points[i.max(1) - 1]).normalized();
        let level = (0..n).find(|&i| tangent(i).y > -0.8).unwrap_or(0);
        let headings: Vec<V3> = (0..n)
            .map(|i| {
                let t = tangent(i.max(level));
                v3(t.x, 0.0, t.z).normalized()
            })
            .collect();
        let mut track = Self { points, headings, railed: (0, lip_at) };
        // Os fios nascem no próprio aro.
        track.railed.0 = (0..n).find(|&i| track.rail_point(i, 0.0).y < RING_Y).unwrap_or(0);
        track
    }

    pub fn length(&self) -> f32 {
        (self.points.len() - 1) as f32 * SPACING
    }

    fn locate(&self, s: f32) -> (usize, f32) {
        let f = (s / SPACING).clamp(0.0, (self.points.len() - 1) as f32);
        let i = (f as usize).min(self.points.len() - 2);
        (i, f - i as f32)
    }

    pub fn position(&self, s: f32) -> V3 {
        let (i, u) = self.locate(s);
        self.points[i].lerp(self.points[i + 1], u)
    }

    /// Rola sem escorregar, com os discos do número na banda de rodagem: de lado, o número
    /// não se lê até a bola se virar no fim.
    pub fn rolling(&self, s: f32) -> Quat {
        let (i, u) = self.locate(s);
        let heading = self.headings[i].lerp(self.headings[i + 1], u).normalized();
        let axle = v3(0.0, 1.0, 0.0).cross(heading);
        // Apoiada em dois fios, a bola gira sobre um raio menor que o dela.
        let angle = s / (BALL_R * 0.85);
        Quat::axis_angle(axle, angle % std::f32::consts::TAU).mul(Quat::facing(heading))
    }

    /// Avança posição e velocidade ao longo do caminho.
    pub fn roll(&self, s: &mut f32, v: &mut f32, dt: f32) {
        let mut left = dt;
        while left > 0.0 && *s < self.length() {
            let h = left.min(1.0 / 240.0);
            left -= h;
            let (i, _) = self.locate(*s);
            let slope = (self.points[i].y - self.points[i + 1].y) / SPACING;
            // 5/7: parte da energia vai para a rotação.
            *v += (GRAVITY * slope * 5.0 / 7.0 - DRAG * *v) * h;
            *v = v.max(0.25);
            *s = (*s + *v * h).min(self.length());
        }
    }

    /// Para onde a bola se apoia: para baixo no trilho, para trás na curva de entrada.
    fn under(&self, i: usize) -> V3 {
        let n = self.points.len();
        let t = (self.points[(i + 1).min(n - 1)] - self.points[i.max(1) - 1]).normalized();
        let flat = t.dot(self.headings[i]);
        self.headings[i] * t.y - v3(0.0, flat, 0.0)
    }

    fn rail_point(&self, i: usize, side: f32) -> V3 {
        let depth = ((BALL_R + TUBE_R).powi(2) - GAUGE * GAUGE).sqrt();
        let lateral = v3(0.0, 1.0, 0.0).cross(self.headings[i]);
        // No alto os fios se abrem até encostar no aro.
        let (near, far) = (depth.hypot(GAUGE), RING_R);
        let flare = 1.0 + (far / near - 1.0) * smoothstep(FLARE.0, FLARE.1, self.points[i].y);
        self.points[i] + (lateral * (GAUGE * side) + self.under(i) * depth) * flare
    }

    pub fn mesh(&self) -> Mesh {
        let wires = [-1.0, 1.0].map(|side| {
            (self.railed.0..=self.railed.1)
                .map(|i| self.rail_point(i, side))
                .collect::<Vec<_>>()
        });
        mesh::tubes(&wires, TUBE_R, 8)
    }

    /// Travessas que unem os fios: centro e orientação (eixo Y da haste ao longo da travessa).
    pub fn ties(&self) -> Vec<(V3, Quat)> {
        (self.railed.0 + 3..self.railed.1)
            .step_by(9)
            .map(|i| {
                let p = self.rail_point(i, 0.0) + self.under(i) * TUBE_R;
                let across = Quat::axis_angle(v3(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2);
                (p, Quat::facing(self.headings[i]).mul(across))
            })
            .collect()
    }

    /// Topo de cada coluna de apoio.
    pub fn supports(&self) -> Vec<V3> {
        self.ties().into_iter().skip(3).step_by(4).map(|(p, _)| p).collect()
    }

    pub const TIE_LEN: f32 = GAUGE * 2.0;
}

/// Pontos a distâncias iguais, para índice e distância percorrida serem a mesma coisa.
fn resample(path: &[V3]) -> Vec<V3> {
    let total: f32 = path.windows(2).map(|w| (w[1] - w[0]).len()).sum();
    let n = (total / SPACING).round().max(2.0) as usize;
    let mut out = Vec::with_capacity(n + 1);
    let (mut seg, mut walked) = (0, 0.0);
    for k in 0..=n {
        let want = total * k as f32 / n as f32;
        loop {
            let len = (path[seg + 1] - path[seg]).len();
            if walked + len >= want || seg + 2 >= path.len() {
                let u = if len > 1e-6 { (want - walked) / len } else { 0.0 };
                out.push(path[seg].lerp(path[seg + 1], u.clamp(0.0, 1.0)));
                break;
            }
            walked += len;
            seg += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{CUP_REST, MOUTH, PULL_SECS};
    use super::*;

    fn track() -> Track {
        Track::new(MOUTH, CUP_REST)
    }

    #[test]
    fn ball_arrives_before_the_number_is_announced() {
        let t = track();
        let (mut s, mut v, mut secs) = (0.0, 0.0, 0.0);
        while s < t.length() && secs < 10.0 {
            t.roll(&mut s, &mut v, 1.0 / 60.0);
            secs += 1.0 / 60.0;
        }
        let total = PULL_SECS + secs;
        let budget = crate::scene::RAIL_MS as f32 / 1000.0;
        assert!((budget - 0.45..budget - 0.05).contains(&total), "{total}s para {budget}s");
    }

    #[test]
    fn path_goes_downhill_and_clears_the_posts() {
        let t = track();
        assert!((t.position(0.0) - MOUTH).len() < 1e-3);
        assert!((t.position(t.length()) - CUP_REST).len() < 1e-3);
        for w in t.points.windows(2) {
            assert!(w[1].y <= w[0].y + 1e-4, "sobe em {:?}", w[0]);
            assert!(((w[1] - w[0]).len() - SPACING).abs() < SPACING * 0.25);
        }
        for p in &t.points[t.railed.0..t.railed.1] {
            let post = (p.x.abs() - 1.24).hypot(p.z);
            assert!(post > BALL_R + 0.06, "bate no poste em {p:?}");
        }
    }

    #[test]
    fn ball_drops_straight_from_the_nozzle_through_the_ring() {
        let t = track();
        // Nem um fio de cabelo para o lado enquanto está dentro do gargalo.
        for p in t.points.iter().take_while(|p| p.y > 1.04) {
            assert!(p.x.hypot(p.z) < 0.01, "sai do eixo em {p:?}");
        }
        // Passa por dentro do aro...
        for p in &t.points {
            let h = (RING_Y - p.y).abs();
            if h < BALL_R {
                let reach = p.x.hypot(p.z) + (BALL_R * BALL_R - h * h).sqrt();
                assert!(reach < RING_R - 0.01, "raspa no aro em {p:?}");
            }
        }
        for side in [-1.0, 1.0] {
            let p = t.rail_point(t.railed.0, side);
            let off = (p.x.hypot(p.z) - RING_R).hypot(p.y - RING_Y);
            assert!(off < 0.04, "fio solto do aro: {off}");
        }
        // ...e encontra os dois fios logo abaixo, encostados nela do começo ao fim.
        for i in t.railed.0..t.railed.1 {
            for side in [-1.0, 1.0] {
                let gap = (t.rail_point(i, side) - t.points[i]).len() - BALL_R - TUBE_R;
                let free = t.points[i].y > FLARE.0;
                assert!(gap > -0.002 && (free || gap < 0.002), "folga {gap} no ponto {i}");
            }
        }
    }

    #[test]
    fn number_stays_hidden_while_crossing_the_front() {
        let t = track();
        let front: Vec<f32> = (0..=(t.length() / SPACING) as usize)
            .map(|i| i as f32 * SPACING)
            .filter(|&s| t.position(s).z > 0.8)
            .collect();
        assert!(front.len() > 20);
        for s in front {
            let pole = t.rolling(s).rotate(v3(0.0, 0.0, 1.0));
            assert!(pole.z.abs() < 0.45, "número de frente em {:?}", t.position(s));
        }
    }
}
