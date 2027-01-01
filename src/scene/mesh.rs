//! Malhas geradas por código (posição + normal intercaladas). Nada é baixado.

use super::math::{v3, V3};
use std::f32::consts::{PI, TAU};

#[derive(Default)]
pub struct Mesh {
    /// x, y, z, nx, ny, nz por vértice.
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
}

impl Mesh {
    fn push(&mut self, p: V3, n: V3) -> u16 {
        let i = (self.vertices.len() / 6) as u16;
        self.vertices.extend_from_slice(&[p.x, p.y, p.z, n.x, n.y, n.z]);
        i
    }

    /// Costura uma grade `(cols + 1) x (rows + 1)` a partir do vértice `base`.
    fn stitch(&mut self, base: u16, cols: u16, rows: u16) {
        let w = cols + 1;
        for r in 0..rows {
            for c in 0..cols {
                let a = base + r * w + c;
                self.indices
                    .extend_from_slice(&[a, a + w, a + 1, a + 1, a + w, a + w + 1]);
            }
        }
    }
}

pub fn sphere(segments: u16, rings: u16) -> Mesh {
    let mut m = Mesh::default();
    for r in 0..=rings {
        let (sp, cp) = (r as f32 / rings as f32 * PI).sin_cos();
        for s in 0..=segments {
            let (st, ct) = (s as f32 / segments as f32 * TAU).sin_cos();
            let p = v3(sp * st, cp, sp * ct);
            m.push(p, p);
        }
    }
    m.stitch(0, segments, rings);
    m
}

/// Grão de feijão deitado: comprido em X, achatado em Y e curvado, com a reentrância em +Z.
pub fn bean(segments: u16, rings: u16) -> Mesh {
    let shape = |p: V3| {
        // Uma ponta um pouco mais gorda que a outra.
        let fat = 1.0 + 0.1 * p.x;
        v3(p.x * 1.06, p.y * 0.6 * fat, p.z * 0.7 * fat - 0.3 * (-4.5 * p.x * p.x).exp() * (0.4 + 0.6 * p.z.max(0.0)) + 0.06)
    };
    let mut m = sphere(segments, rings);
    for v in m.vertices.chunks_mut(6) {
        let p = v3(v[0], v[1], v[2]);
        // Normal pela deformação de dois vizinhos na esfera.
        let side = if p.y.abs() > 0.9 { v3(1.0, 0.0, 0.0) } else { v3(0.0, 1.0, 0.0) };
        let t = side.cross(p).normalized();
        let b = p.cross(t);
        let e = 0.01;
        let at = |d: V3| shape((p + d * e).normalized());
        let n = (at(t) - at(-t)).cross(at(b) - at(-b)).normalized();
        let n = if n.dot(p) < 0.0 { -n } else { n };
        let q = shape(p);
        v.copy_from_slice(&[q.x, q.y, q.z, n.x, n.y, n.z]);
    }
    m
}

/// Anel de raio 1 no plano YZ (eixo X), ou um arco dele.
pub fn torus(tube: f32, arc: f32, segments: u16, sides: u16) -> Mesh {
    let mut m = Mesh::default();
    for s in 0..=segments {
        let (sa, ca) = (s as f32 / segments as f32 * arc).sin_cos();
        let radial = v3(0.0, ca, sa);
        for t in 0..=sides {
            let (st, ct) = (t as f32 / sides as f32 * TAU).sin_cos();
            let n = radial * ct + v3(st, 0.0, 0.0);
            m.push(radial + n * tube, n);
        }
    }
    m.stitch(0, sides, segments);
    m
}

/// Um tubo redondo por caminho. Os caminhos não podem ser verticais.
pub fn tubes(paths: &[Vec<V3>], radius: f32, sides: u16) -> Mesh {
    let mut m = Mesh::default();
    for path in paths {
        let base = (m.vertices.len() / 6) as u16;
        for i in 0..path.len() {
            let t = (path[(i + 1).min(path.len() - 1)] - path[i.max(1) - 1]).normalized();
            let side = v3(0.0, 1.0, 0.0).cross(t).normalized();
            let up = t.cross(side);
            for k in 0..=sides {
                let (sa, ca) = (k as f32 / sides as f32 * TAU).sin_cos();
                let n = side * ca + up * sa;
                m.push(path[i] + n * radius, n);
            }
        }
        m.stitch(base, sides, path.len() as u16 - 1);
    }
    m
}

/// Sólido de revolução em torno de Y. O perfil `(raio, y)` vai de cima para baixo.
/// `smooth` suaviza as normais entre segmentos; sem ele as quinas ficam vivas.
pub fn lathe(profile: &[(f32, f32)], smooth: bool, segments: u16) -> Mesh {
    let seg_normal = |i: usize| {
        let ((r0, y0), (r1, y1)) = (profile[i], profile[i + 1]);
        let (dr, dy) = (r1 - r0, y1 - y0);
        let l = (dr * dr + dy * dy).sqrt().max(1e-6);
        (-dy / l, dr / l)
    };
    let last = profile.len() - 2;
    let mut m = Mesh::default();
    for i in 0..=last {
        let base = (m.vertices.len() / 6) as u16;
        for end in 0..2 {
            let (r, y) = profile[i + end];
            let (mut nr, mut ny) = seg_normal(i);
            if smooth {
                let other = if end == 0 { i.saturating_sub(1) } else { (i + 1).min(last) };
                let (or, oy) = seg_normal(other);
                nr += or;
                ny += oy;
            }
            for s in 0..=segments {
                let (st, ct) = (s as f32 / segments as f32 * TAU).sin_cos();
                m.push(v3(r * st, y, r * ct), v3(nr * st, ny, nr * ct).normalized());
            }
        }
        m.stitch(base, segments, 1);
    }
    m
}

/// Calha rasa ao longo de X (comprimento 1, raio interno 1). A borda baixa deixa o número à vista.
pub fn trough(thickness: f32) -> Mesh {
    const N: u16 = 18;
    let mut m = Mesh::default();
    let arc = |i: u16| {
        let a = PI * (0.22 + 0.56 * i as f32 / N as f32);
        v3(0.0, -a.sin(), a.cos())
    };
    for (radius, sign) in [(1.0, -1.0), (1.0 + thickness, 1.0)] {
        let base = (m.vertices.len() / 6) as u16;
        for x in [-0.5, 0.5] {
            for i in 0..=N {
                let d = arc(i);
                m.push(v3(x, 0.0, 0.0) + d * radius, d * sign);
            }
        }
        m.stitch(base, N, 1);
    }
    // Bordas de cima e tampas das pontas.
    for i in [0, N] {
        let base = (m.vertices.len() / 6) as u16;
        for x in [-0.5, 0.5] {
            for r in [1.0, 1.0 + thickness] {
                m.push(v3(x, 0.0, 0.0) + arc(i) * r, v3(0.0, 1.0, 0.0));
            }
        }
        m.stitch(base, 1, 1);
    }
    for x in [-0.5f32, 0.5] {
        let base = (m.vertices.len() / 6) as u16;
        for r in [1.0, 1.0 + thickness] {
            for i in 0..=N {
                m.push(v3(x, 0.0, 0.0) + arc(i) * r, v3(x.signum(), 0.0, 0.0));
            }
        }
        m.stitch(base, N, 1);
    }
    m
}

/// Quadrado unitário no chão (XZ), de -1 a 1.
pub fn ground() -> Mesh {
    let mut m = Mesh::default();
    for z in [-1.0, 1.0] {
        for x in [-1.0, 1.0] {
            m.push(v3(x, 0.0, z), v3(0.0, 1.0, 0.0));
        }
    }
    m.stitch(0, 1, 1);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meshes_are_well_formed() {
        let all = [
            sphere(36, 24),
            bean(36, 24),
            torus(0.02, TAU, 96, 8),
            lathe(&[(0.0, 1.0), (1.0, 0.8), (0.5, 0.0)], true, 48),
            lathe(&[(1.0, 1.0), (1.0, 0.0)], false, 48),
            trough(0.1),
            tubes(&[vec![V3::ZERO, v3(1.0, 0.1, 0.0), v3(1.5, 0.0, 1.0)]], 0.02, 8),
            ground(),
        ];
        for (k, m) in all.iter().enumerate() {
            let count = m.vertices.len() / 6;
            assert!(count < u16::MAX as usize);
            assert!(m.indices.iter().all(|&i| (i as usize) < count), "malha {k}");
            for v in m.vertices.chunks(6) {
                let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
                assert!((len - 1.0).abs() < 1e-3, "normal ruim na malha {k}: {len}");
            }
        }
    }

    #[test]
    fn lathe_wall_normals_point_outwards() {
        let m = lathe(&[(1.0, 1.0), (1.0, 0.0)], false, 12);
        for v in m.vertices.chunks(6) {
            assert!(v[0] * v[3] + v[2] * v[5] > 0.9);
        }
    }
}
