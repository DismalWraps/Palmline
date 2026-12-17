//! The title's camera as the feature wants it ([`View`]): rows, a matrix
//! per space, and the clip space of one frame to the next's.

use super::inputs::{Camera, Inputs};

pub(super) type M4 = [[f64; 4]; 4];

pub(super) fn mul(a: &M4, b: &M4) -> M4 {
    let mut out = [[0.0; 4]; 4];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

pub(super) fn single(m: &M4) -> [[f32; 4]; 4] {
    m.map(|row| row.map(|v| v as f32))
}

/// A far plane from here on is at infinity: the projections leave it out, and
/// the far distance that goes with them is this one, which is finite.
pub(super) const FAR_LIMIT: f32 = 1e30;

/// A camera as the feature wants it. Vectors are rows and a matrix stands
/// to their right, as in the title: translation in the fourth row.
#[derive(Clone, Copy)]
pub(super) struct View {
    /// Camera space to the world, and back.
    to_world: M4,
    pub(super) from_world: M4,
    /// Camera space to clip space without jitter, and back.
    pub(super) to_clip: M4,
    pub(super) from_clip: M4,
    pub(super) near: f32,
    pub(super) far: f32,
    /// Radians.
    pub(super) fov: f32,
    pub(super) aspect: f32,
}

impl View {
    /// From the title's camera, if it is one: finite, its axes of length
    /// one and at right angles, and its projection the one the dispatch
    /// names.
    pub(super) fn of(camera: &Camera, inputs: &Inputs) -> Option<View> {
        View::of_dispatch(camera, inputs.planes, inputs.fov, inputs.depth_inverted)
    }

    /// [`View::of`], from what it reads of the dispatch: its two planes, its
    /// field of view in radians and whether its depth is inverted.
    ///
    /// The dispatch names the camera's projection when its near plane, its
    /// far plane and its field of view are each the record's to a thousandth.
    /// A far plane at infinity ([`FAR_LIMIT`]) is the record's only if the
    /// record's is there too, and the projection is then the one without a
    /// far plane. A dispatch with a plane or a field of view no projection
    /// has (not a number, not positive, half a turn or more) names none.
    pub(super) fn of_dispatch(camera: &Camera, planes: [f32; 2], dispatch_fov: f32, depth_inverted: bool) -> Option<View> {
        let m = camera.matrix;
        let axis = |i: usize| [f64::from(m[i][0]), f64::from(m[i][1]), f64::from(m[i][2])];
        let (right, up, back, at) = (axis(0), axis(1), axis(2), axis(3));
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let all = [right, up, back, at];
        if !all.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let unit = |a: [f64; 3]| (dot(a, a) - 1.0).abs() < 0.02;
        let square = |a: [f64; 3], b: [f64; 3]| dot(a, b).abs() < 0.02;
        if !(unit(right) && unit(up) && unit(back) && square(right, up) && square(up, back) && square(back, right)) {
            return None;
        }
        // Whichever way round the record has them (the title swaps the
        // dispatch's two when its depth is inverted).
        let distance = |v: f32| if v >= FAR_LIMIT { f64::INFINITY } else { f64::from(v) };
        let (near, far) = (distance(camera.near.min(camera.far)), distance(camera.near.max(camera.far)));
        let fov = f64::from(camera.fov_degrees).to_radians();
        let aspect = f64::from(camera.aspect);
        if !(near > 0.0 && far > near && fov > 0.01 && fov < 3.1 && aspect > 0.1 && aspect < 10.0) {
            return None;
        }
        // (`min` and `max` below pass over a NaN, so it is refused first.)
        let dispatch_fov = f64::from(dispatch_fov);
        if !(planes.iter().all(|&p| p > 0.0) && dispatch_fov > 0.0 && dispatch_fov < std::f64::consts::PI) {
            return None;
        }
        // The dispatch's planes and field of view come from this record.
        let (least, most) = (distance(planes[0].min(planes[1])), distance(planes[0].max(planes[1])));
        // (Infinity is close to itself alone: a share of it bounds nothing.)
        let close = |a: f64, b: f64| a == b || (a - b).abs() <= 1e-3 * a.abs().max(b.abs()).min(f64::MAX);
        if !(close(near, least) && close(far, most) && close(fov, dispatch_fov)) {
            return None;
        }
        let to_world = [
            [right[0], right[1], right[2], 0.0],
            [up[0], up[1], up[2], 0.0],
            [back[0], back[1], back[2], 0.0],
            [at[0], at[1], at[2], 1.0],
        ];
        // The inverse of a rotation and a translation.
        let from_world = [
            [right[0], up[0], back[0], 0.0],
            [right[1], up[1], back[1], 0.0],
            [right[2], up[2], back[2], 0.0],
            [-dot(at, right), -dot(at, up), -dot(at, back), 1.0],
        ];
        // The camera looks down its negative third axis; depth runs from 0
        // at the near plane to 1 at the far one, or the other way round.
        let (sx, sy) = (1.0 / ((fov / 2.0).tan() * aspect), 1.0 / (fov / 2.0).tan());
        let (a, b) = match (far.is_infinite(), depth_inverted) {
            (false, true) => (near / (far - near), near * far / (far - near)),
            (false, false) => (far / (near - far), near * far / (near - far)),
            (true, true) => (0.0, near),
            (true, false) => (-1.0, -near),
        };
        let to_clip = [[sx, 0.0, 0.0, 0.0], [0.0, sy, 0.0, 0.0], [0.0, 0.0, a, -1.0], [0.0, 0.0, b, 0.0]];
        let from_clip = [[1.0 / sx, 0.0, 0.0, 0.0], [0.0, 1.0 / sy, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0 / b], [0.0, 0.0, -1.0, a / b]];
        Some(View { to_world, from_world, to_clip, from_clip, near: near as f32, far: (far as f32).min(FAR_LIMIT), fov: fov as f32, aspect: aspect as f32 })
    }

    /// This camera's clip space to `other`'s.
    pub(super) fn clip_to_clip_of(&self, other: &View) -> M4 {
        mul(&mul(&mul(&self.from_clip, &self.to_world), &other.from_world), &other.to_clip)
    }

    /// The camera in the world: its right, up and forward axes and its
    /// position.
    pub(super) fn axes(&self) -> [[f32; 3]; 4] {
        let row = |i: usize, sign: f64| [0, 1, 2].map(|j| (self.to_world[i][j] * sign) as f32);
        [row(0, 1.0), row(1, 1.0), row(2, -1.0), row(3, 1.0)]
    }
}

/// Camera matrices and world basis for a single upscaler dispatch,
/// derived from the title's viewport record and validated against the
/// dispatch's planes and field of view ([`View::of_dispatch`]). Row-major,
/// right-handed (`clip = [x, y, z, 1] * M`), matching NVIDIA NGX
/// expectations; the camera looks down its negative `back` axis.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DispatchView {
    /// The world to camera space, and camera space to clip space without
    /// jitter.
    pub(crate) world_to_view: [[f32; 4]; 4],
    pub(crate) view_to_clip: [[f32; 4]; 4],
    /// The camera's axes in the world, of length one: `back` points away
    /// from what it looks at (forward is its negative).
    pub(crate) right: [f32; 3],
    pub(crate) up: [f32; 3],
    pub(crate) back: [f32; 3],
    /// The projection's horizontal and vertical scale: one over the tangent
    /// of half the field of view, the horizontal one divided by the aspect.
    pub(crate) scale: [f32; 2],
}

impl DispatchView {
    fn from_view(view: &View) -> Self {
        let axis = |i: usize| [0, 1, 2].map(|j| view.to_world[i][j] as f32);
        DispatchView {
            world_to_view: single(&view.from_world),
            view_to_clip: single(&view.to_clip),
            right: axis(0),
            up: axis(1),
            back: axis(2),
            scale: [view.to_clip[0][0] as f32, view.to_clip[1][1] as f32],
        }
    }

    /// [`dispatch_view`] for camera record `camera`.
    fn of_dispatch(camera: &Camera, planes: [f32; 2], fov: f32, depth_inverted: bool) -> Option<Self> {
        View::of_dispatch(camera, planes, fov, depth_inverted).map(|view| DispatchView::from_view(&view))
    }
}

/// The title's camera for the dispatch being recorded, on the thread that
/// records it ([`set_camera_source`]), as a [`DispatchView`]: `None` without
/// a camera source, without a camera this frame, or when the camera is no
/// camera or not the one the dispatch's two planes (either way round),
/// field of view in radians and depth direction name ([`View::of_dispatch`]).
pub(crate) fn dispatch_view(planes: [f32; 2], fov: f32, depth_inverted: bool) -> Option<DispatchView> {
    let camera = super::inputs::CAMERA_SOURCE.get()?()?;
    DispatchView::of_dispatch(&camera, planes, fov, depth_inverted)
}

#[cfg(test)]
mod dispatch_view_tests {
    use super::{Camera, DispatchView};

    const NEAR: f32 = 0.2;
    const FAR: f32 = 900.0;
    const FOV_DEGREES: f32 = 60.0;
    const ASPECT: f32 = 16.0 / 9.0;
    const AT: [f32; 3] = [10.0, 2.0, -5.0];

    /// A camera at [`AT`] with the world's axes (right x, up y, back z).
    fn camera() -> Camera {
        Camera {
            matrix: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [AT[0], AT[1], AT[2], 1.0]],
            near: NEAR,
            far: FAR,
            fov_degrees: FOV_DEGREES,
            aspect: ASPECT,
        }
    }

    /// The depth a point of the world `ahead` in front of the camera lands
    /// at: the row vector times the world-to-view, then view-to-clip, divided.
    fn depth(view: &DispatchView, ahead: f32) -> f64 {
        let p = [f64::from(AT[0]), f64::from(AT[1]), f64::from(AT[2] - ahead), 1.0];
        let through = |m: &[[f32; 4]; 4], v: [f64; 4]| [0, 1, 2, 3].map(|j| (0..4).map(|k| v[k] * f64::from(m[k][j])).sum::<f64>());
        let clip = through(&view.view_to_clip, through(&view.world_to_view, p));
        clip[2] / clip[3]
    }

    /// The vertical scale is one over the tangent of half the field of view
    /// (60 degrees: 1 / tan 30 = 1.732, not 1 / tan 60 = 0.577), and with
    /// the dispatch's planes swapped for an inverted depth the near plane
    /// is at depth 1 and the far one at 0; the same camera with its planes
    /// in order and depth not inverted is the control, near at 0, far at 1.
    #[test]
    fn dispatch_view_uses_half_fov_and_handles_swapped_inverted_planes() {
        let fov = FOV_DEGREES.to_radians();
        let view = DispatchView::of_dispatch(&camera(), [FAR, NEAR], fov, true).expect("the dispatch's camera");
        let half = (f64::from(FOV_DEGREES) / 2.0).to_radians();
        assert!((f64::from(view.scale[1]) - 1.0 / half.tan()).abs() < 1e-5, "vertical scale {}", view.scale[1]);
        assert!((f64::from(view.scale[1]) - 1.0 / (2.0 * half).tan()).abs() > 1.0, "not the whole field of view");
        let horizontal = 1.0 / (half.tan() * f64::from(ASPECT));
        assert!((f64::from(view.scale[0]) - horizontal).abs() < 1e-5, "horizontal scale {}", view.scale[0]);
        assert_eq!((view.right, view.up, view.back), ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]));
        assert!((depth(&view, NEAR) - 1.0).abs() < 1e-4, "near at {}", depth(&view, NEAR));
        assert!(depth(&view, FAR).abs() < 1e-4, "far at {}", depth(&view, FAR));

        let control = DispatchView::of_dispatch(&camera(), [NEAR, FAR], fov, false).expect("the dispatch's camera");
        assert!(depth(&control, NEAR).abs() < 1e-4, "near at {}", depth(&control, NEAR));
        assert!((depth(&control, FAR) - 1.0).abs() < 1e-4, "far at {}", depth(&control, FAR));

        // Yawed 90 degrees about +Y (right = -Z, up = +Y, back = +X, forward = -X):
        // a transposed rotation would flip right/back and invert world-to-view.
        let yawed_cam = Camera {
            matrix: [
                [0.0, 0.0, -1.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [1.0, 0.0, 0.0, 0.0],
                [AT[0], AT[1], AT[2], 1.0],
            ],
            near: NEAR,
            far: FAR,
            fov_degrees: FOV_DEGREES,
            aspect: ASPECT,
        };
        let yawed = DispatchView::of_dispatch(&yawed_cam, [FAR, NEAR], fov, true).expect("yawed camera");
        assert_eq!((yawed.right, yawed.up, yawed.back), ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]));
        let through = |m: &[[f32; 4]; 4], v: [f64; 4]| [0, 1, 2, 3].map(|j| (0..4).map(|k| v[k] * f64::from(m[k][j])).sum::<f64>());
        // Point NEAR units ahead along forward (-back = -X) lands at view (0, 0, -NEAR) -> depth 1.
        let ahead_near = [f64::from(AT[0] - NEAR), f64::from(AT[1]), f64::from(AT[2]), 1.0];
        let v_near = through(&yawed.world_to_view, ahead_near);
        assert!(v_near[0].abs() < 1e-4 && v_near[1].abs() < 1e-4 && (v_near[2] + f64::from(NEAR)).abs() < 1e-4, "view {v_near:?}");
        let c_near = through(&yawed.view_to_clip, v_near);
        assert!((c_near[2] / c_near[3] - 1.0).abs() < 1e-4, "yawed near depth {}", c_near[2] / c_near[3]);

        // Not the dispatch's camera: another field of view, or other planes.
        assert!(DispatchView::of_dispatch(&camera(), [FAR, NEAR], 2.0 * fov, true).is_none());
        assert!(DispatchView::of_dispatch(&camera(), [FAR, 2.0 * NEAR], fov, true).is_none());
    }
}
