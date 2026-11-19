//! The camera: position, yaw / pitch, vertical field of view, and the
//! per-frame image-plane constants the ray generators use (fraktal256's
//! Camera::setup).

use crate::math::{Mat3, Vec3};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Camera {
    pub pos: Vec3,
    /// what f32 cannot hold of the position at `pos`: the camera is at
    /// `pos + fine` (deep in a fractal, or as a micrometre-tall walker, steps
    /// are smaller than f32's half a micrometre six metres out). Rendering
    /// anchors at `pos` and starts the camera's rays `fine` from it.
    pub fine: Vec3,
    /// radians: 0 looks along -z
    pub yaw: f32,
    pub pitch: f32,
    /// vertical field of view, degrees
    pub fov: f32,
    /// forward, right and up
    pub f: Vec3,
    pub r: Vec3,
    pub u: Vec3,
    /// image plane: x = col * kx + bx, y = row * ky + by (pixel centres)
    pub kx: f32,
    pub bx: f32,
    pub ky: f32,
    pub by: f32,
    /// the angle one pixel covers (radians), for level of detail
    pub pixel_angle: f32,
    /// game mode's walker on a floor of its own: its frame (rows: its x, up
    /// and z in the world), which yaw and pitch are in (None: y is up)
    pub frame: Option<Mat3>,
}

impl Camera {
    pub fn new(pos: Vec3, yaw: f32, pitch: f32, fov: f32) -> Camera {
        Camera { pos, yaw, pitch, fov, ..Default::default() }
    }

    /// The basis and image-plane constants for a `w` x `h` image.
    pub fn setup(&mut self, w: u32, h: u32) {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.f = Vec3::new(-sy * cp, sp, -cy * cp);
        self.r = Vec3::new(cy, 0.0, -sy);
        self.u = self.r.cross(self.f);
        if let Some(m) = self.frame {
            (self.f, self.r, self.u) = (m.apply(self.f), m.apply(self.r), m.apply(self.u));
        }
        let tan_y = (self.fov.to_radians() * 0.5).tan();
        let (w, h) = (w as f32, h as f32);
        let tan_x = w / h * tan_y;
        self.kx = 2.0 * tan_x / w;
        self.bx = self.kx * 0.5 - tan_x;
        self.ky = -2.0 * tan_y / h;
        self.by = self.ky * 0.5 + tan_y;
        self.pixel_angle = 2.0 * tan_y / h;
    }

    /// Unit direction through pixel (col, row).
    pub fn ray(&self, col: f32, row: f32) -> Vec3 {
        let v = row * self.ky + self.by;
        let px = col * self.kx + self.bx;
        (self.r * px + self.u * v + self.f).normalize()
    }

    /// Moves in the camera's frame: x right, y world up, z forward.
    pub fn fly(&mut self, local: Vec3) {
        self.translate(self.fly_dir(local));
    }

    /// Where the camera is, in f64.
    pub fn exact(&self) -> [f64; 3] {
        [0, 1, 2].map(|i| self.pos.to_array()[i] as f64 + self.fine.to_array()[i] as f64)
    }

    /// Puts the camera at `p` (f64): `pos` its f32 rounding, `fine` the rest.
    pub fn set_exact(&mut self, p: [f64; 3]) {
        self.pos = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
        self.fine = Vec3::new((p[0] - self.pos.x as f64) as f32, (p[1] - self.pos.y as f64) as f32, (p[2] - self.pos.z as f64) as f32);
    }

    /// Puts the camera at `p`, exactly.
    pub fn place(&mut self, p: Vec3) {
        self.pos = p;
        self.fine = Vec3::ZERO;
    }

    /// Moves the camera by `v`, keeping what f32 cannot (`fine`): steps far
    /// below its precision add up.
    pub fn translate(&mut self, v: Vec3) {
        let e = self.exact();
        self.set_exact([e[0] + v.x as f64, e[1] + v.y as f64, e[2] + v.z as f64]);
    }

    /// `local` (right, up, forward) in world directions, as `fly` moves.
    pub fn fly_dir(&self, local: Vec3) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let f = Vec3::new(-sy * cp, sp, -cy * cp);
        let r = Vec3::new(cy, 0.0, -sy);
        r * local.x + Vec3::Y * local.y + f * local.z
    }

    pub fn look(&mut self, dyaw: f32, dpitch: f32) {
        self.yaw = (self.yaw + dyaw) % core::f32::consts::TAU;
        self.pitch = (self.pitch + dpitch).clamp(-1.55, 1.55);
    }

    /// Forward, right and up as the yaw and pitch give them (as `setup`
    /// does, without an image's constants).
    pub fn basis(&self) -> [Vec3; 3] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let f = Vec3::new(-sy * cp, sp, -cy * cp);
        let r = Vec3::new(cy, 0.0, -sy);
        let u = r.cross(f);
        match self.frame {
            Some(m) => [m.apply(f), m.apply(r), m.apply(u)],
            None => [f, r, u],
        }
    }

    /// Turns the camera as `look` does while moving it around `pivot`, so
    /// that the pivot stays where it is in the view, at its distance: the
    /// view turns about that point.
    pub fn orbit(&mut self, pivot: [f64; 3], dyaw: f32, dpitch: f32) {
        let was = self.basis();
        let e = self.exact();
        let off: [f64; 3] = std::array::from_fn(|i| e[i] - pivot[i]);
        // (where the camera is from the pivot, in its own frame: the same
        // in the frame it turns to)
        let local = was.map(|a| a.to_array().iter().zip(&off).map(|(a, o)| *a as f64 * o).sum::<f64>());
        self.look(dyaw, dpitch);
        let now = self.basis();
        self.set_exact(std::array::from_fn(|i| pivot[i] + now.iter().zip(&local).map(|(a, l)| a.to_array()[i] as f64 * l).sum::<f64>()));
    }

    /// The pose (what moving the camera changes), for "did the view change".
    pub fn pose(&self) -> [f32; 18] {
        let m = self.frame.unwrap_or(Mat3::IDENTITY).to_array();
        [self.pos.x, self.pos.y, self.pos.z, self.fine.x, self.fine.y, self.fine.z, self.yaw, self.pitch, self.fov, m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Orbiting turns the view about a point: the point stays where it is in
    /// the view and as far off; a turn and its reverse come back; a whole
    /// turn about it comes round; and the pitch stops where looking does.
    #[test]
    fn orbit_keeps_the_pivot_in_place() {
        let pivot = [1.5f64, 0.7, -3.0];
        let mut cam = Camera::new(Vec3::new(4.0, 2.0, 5.0), 0.3, -0.2, 60.0);
        // the pivot as the camera sees it: along its right, up and forward
        let seen = |c: &Camera| {
            let [f, r, u] = c.basis();
            let e = c.exact();
            let d = Vec3::new((pivot[0] - e[0]) as f32, (pivot[1] - e[1]) as f32, (pivot[2] - e[2]) as f32);
            [d.dot(r), d.dot(u), d.dot(f)]
        };
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-4);
        let (start, at) = (cam, seen(&cam));
        cam.orbit(pivot, 0.4, 0.25);
        assert!(close(seen(&cam), at), "{:?} against {at:?}", seen(&cam));
        assert!((cam.yaw - 0.7).abs() < 1e-6 && (cam.pitch - 0.05).abs() < 1e-6, "it turns as looking does");
        assert!((cam.pos - start.pos).length() > 1.0, "and moves round the pivot");
        cam.orbit(pivot, -0.4, -0.25);
        assert!((cam.pos - start.pos).length() < 1e-4 && (cam.yaw - start.yaw).abs() < 1e-6);
        // a whole turn, in steps
        for _ in 0..64 {
            cam.orbit(pivot, std::f32::consts::TAU / 64.0, 0.0);
        }
        assert!((cam.pos - start.pos).length() < 1e-3, "{:?}", cam.pos - start.pos);
        // up to straight above, and no further
        for _ in 0..40 {
            cam.orbit(pivot, 0.0, -0.1);
        }
        assert!((cam.pitch + 1.55).abs() < 1e-6 && close(seen(&cam), at));
        // far from the origin and a hair from the pivot: f64 keeps the place
        let far = [1.0e4f64 + 1.0e-5, 20.0, -3.0e3];
        let mut deep = Camera::new(Vec3::ZERO, 1.0, 0.1, 60.0);
        deep.set_exact([far[0] + 3.0e-6, far[1], far[2] + 4.0e-6]);
        deep.orbit(far, 0.5, 0.0);
        let e = deep.exact();
        let d = ((e[0] - far[0]).powi(2) + (e[1] - far[1]).powi(2) + (e[2] - far[2]).powi(2)).sqrt();
        assert!((d - 5.0e-6).abs() < 2.0e-7, "five micrometres off, ten kilometres out: {d}");
    }
}
