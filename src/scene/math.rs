//! Álgebra mínima para a cena: vetores, quatérnios e matrizes 4x4 (coluna-maior, como o WebGL).

use std::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    pub const ZERO: V3 = v3(0.0, 0.0, 0.0);

    pub fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: V3) -> V3 {
        v3(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn normalized(self) -> V3 {
        let l = self.len();
        if l < 1e-6 {
            v3(0.0, 1.0, 0.0)
        } else {
            self * (1.0 / l)
        }
    }

    pub fn lerp(self, o: V3, t: f32) -> V3 {
        self + (o - self) * t
    }
}

impl Add for V3 {
    type Output = V3;
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for V3 {
    type Output = V3;
    fn sub(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for V3 {
    type Output = V3;
    fn mul(self, s: f32) -> V3 {
        v3(self.x * s, self.y * s, self.z * s)
    }
}
impl Neg for V3 {
    type Output = V3;
    fn neg(self) -> V3 {
        self * -1.0
    }
}
impl AddAssign for V3 {
    fn add_assign(&mut self, o: V3) {
        *self = *self + o;
    }
}
impl SubAssign for V3 {
    fn sub_assign(&mut self, o: V3) {
        *self = *self - o;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat {
    pub v: V3,
    pub w: f32,
}

impl Quat {
    pub const IDENTITY: Quat = Quat { v: V3::ZERO, w: 1.0 };

    pub fn axis_angle(axis: V3, angle: f32) -> Quat {
        let (s, c) = (angle * 0.5).sin_cos();
        Quat { v: axis.normalized() * s, w: c }
    }

    pub fn mul(self, o: Quat) -> Quat {
        Quat {
            v: o.v * self.w + self.v * o.w + self.v.cross(o.v),
            w: self.w * o.w - self.v.dot(o.v),
        }
    }

    pub fn normalized(self) -> Quat {
        let l = (self.v.dot(self.v) + self.w * self.w).sqrt().max(1e-6);
        Quat { v: self.v * (1.0 / l), w: self.w / l }
    }

    pub fn rotate(self, p: V3) -> V3 {
        let t = self.v.cross(p) * 2.0;
        p + t * self.w + self.v.cross(t)
    }

    /// Integra uma velocidade angular por `dt`.
    pub fn spin(self, w: V3, dt: f32) -> Quat {
        let dq = Quat { v: w * (0.5 * dt), w: 0.0 }.mul(self);
        Quat { v: self.v + dq.v, w: self.w + dq.w }.normalized()
    }

    pub fn nlerp(self, mut o: Quat, t: f32) -> Quat {
        if self.v.dot(o.v) + self.w * o.w < 0.0 {
            o = Quat { v: -o.v, w: -o.w };
        }
        Quat {
            v: self.v.lerp(o.v, t),
            w: self.w + (o.w - self.w) * t,
        }
        .normalized()
    }

    /// Gira +Z para `dir`, mantendo o "para cima" do número na vertical.
    pub fn facing(dir: V3) -> Quat {
        let d = dir.normalized();
        let yaw = d.x.atan2(d.z);
        let pitch = (-d.y).clamp(-1.0, 1.0).asin();
        Quat::axis_angle(v3(0.0, 1.0, 0.0), yaw).mul(Quat::axis_angle(v3(1.0, 0.0, 0.0), pitch))
    }
}

pub type Mat4 = [f32; 16];

pub fn mat_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    out
}

pub fn trs(p: V3, q: Quat, s: V3) -> Mat4 {
    let x = q.rotate(v3(1.0, 0.0, 0.0)) * s.x;
    let y = q.rotate(v3(0.0, 1.0, 0.0)) * s.y;
    let z = q.rotate(v3(0.0, 0.0, 1.0)) * s.z;
    [
        x.x, x.y, x.z, 0.0, y.x, y.y, y.z, 0.0, z.x, z.y, z.z, 0.0, p.x, p.y, p.z, 1.0,
    ]
}

pub fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    let mut m = [0.0; 16];
    m[0] = f / aspect;
    m[5] = f;
    m[10] = (far + near) / (near - far);
    m[11] = -1.0;
    m[14] = 2.0 * far * near / (near - far);
    m
}

pub fn ortho(half: f32, near: f32, far: f32) -> Mat4 {
    let mut m = [0.0; 16];
    m[0] = 1.0 / half;
    m[5] = 1.0 / half;
    m[10] = -2.0 / (far - near);
    m[14] = -(far + near) / (far - near);
    m[15] = 1.0;
    m
}

pub fn look_at(eye: V3, target: V3) -> Mat4 {
    let f = (target - eye).normalized();
    let r = f.cross(v3(0.0, 1.0, 0.0)).normalized();
    let u = r.cross(f);
    [
        r.x, u.x, -f.x, 0.0, r.y, u.y, -f.y, 0.0, r.z, u.z, -f.z, 0.0,
        -r.dot(eye), -u.dot(eye), f.dot(eye), 1.0,
    ]
}

pub fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facing_points_plus_z_at_target_without_roll() {
        for d in [v3(0.3, 0.5, 1.0), v3(-1.0, -0.2, 0.4), v3(0.0, 0.0, 1.0)] {
            let q = Quat::facing(d);
            assert!((q.rotate(v3(0.0, 0.0, 1.0)) - d.normalized()).len() < 1e-4);
            // O eixo X do número continua horizontal.
            assert!(q.rotate(v3(1.0, 0.0, 0.0)).y.abs() < 1e-4);
        }
    }

    #[test]
    fn view_projection_centers_the_target() {
        let (eye, target) = (v3(1.0, 2.0, 7.0), v3(0.2, 0.5, 0.0));
        let m = mat_mul(&perspective(0.5, 1.3, 0.1, 50.0), &look_at(eye, target));
        let clip = |r: usize| m[r] * target.x + m[4 + r] * target.y + m[8 + r] * target.z + m[12 + r];
        let w = clip(3);
        assert!(w > 0.0);
        assert!((clip(0) / w).abs() < 1e-4 && (clip(1) / w).abs() < 1e-4);
    }
}
