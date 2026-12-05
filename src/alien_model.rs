//! The alien's body: a tall, thin silhouette built from a handful of parented
//! boxes, plus a small system that swings its limbs. Rendering only; the
//! alien's logic and catch radius live in main.rs and are not touched here.

use bevy::prelude::*;

use crate::assets::{MaterialBank, MeshBank};
use crate::{Alien, AlienMode};

/// Walk-cycle state kept on the alien root.
#[derive(Component, Default)]
pub struct AlienGait {
    phase: f32,
    last: Option<Vec3>,
}

/// A limb pivot. `sign` is +1/-1 so opposite limbs swing in antiphase.
#[derive(Component)]
pub struct Limb {
    sign: f32,
    arm: bool,
}

/// Phase radians per metre walked, and swing amplitude in radians.
fn stride(mode: AlienMode) -> (f32, f32) {
    match mode {
        AlienMode::Hunt => (3.4, 0.95),
        _ => (2.4, 0.5),
    }
}

/// Idle sway: phase radians per second and amplitude.
const SWAY: (f32, f32) = (1.1, 0.1);
/// Below this speed (m/s) the alien counts as standing still.
const MOVING: f32 = 0.2;

/// Pure: swing angle (radians) of a limb at `phase`.
pub fn swing_angle(phase: f32, amplitude: f32, sign: f32) -> f32 {
    amplitude * sign * phase.sin()
}

/// Pure: new phase after `dt` seconds having moved `dist` metres.
pub fn advance_phase(phase: f32, mode: AlienMode, dist: f32, dt: f32) -> f32 {
    let p = if dt > 0.0 && dist / dt > MOVING {
        phase + dist * stride(mode).0
    } else {
        phase + dt * SWAY.0
    };
    p % std::f32::consts::TAU
}

/// Pure: amplitude for the current movement.
pub fn amplitude(mode: AlienMode, moving: bool) -> f32 {
    if moving { stride(mode).1 } else { SWAY.1 }
}

pub fn spawn_body(
    root: &mut ChildSpawnerCommands,
    mesh_bank: &MeshBank,
    mats: &MaterialBank,
) {
    let skin = |t: Transform| {
        (
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mats.alien_skin.clone()),
            t,
        )
    };
    // torso and a hunched upper back
    root.spawn(skin(
        Transform::from_xyz(0.0, 1.45, 0.0).with_scale(Vec3::new(0.46, 0.95, 0.28)),
    ));
    root.spawn(skin(
        Transform::from_xyz(0.0, 1.95, 0.08).with_scale(Vec3::new(0.52, 0.3, 0.3)),
    ));
    // elongated head and jaw
    root.spawn(skin(
        Transform::from_xyz(0.0, 2.15, 0.3).with_scale(Vec3::new(0.22, 0.22, 0.6)),
    ));
    root.spawn(skin(
        Transform::from_xyz(0.0, 2.0, 0.34).with_scale(Vec3::new(0.16, 0.08, 0.48)),
    ));
    // glowing eyes
    for off in [-0.08, 0.08] {
        root.spawn((
            Mesh3d(mesh_bank.sphere.clone()),
            MeshMaterial3d(mats.alien_eye.clone()),
            Transform::from_xyz(off, 2.19, 0.55).with_scale(Vec3::splat(0.07)),
        ));
    }
    // limbs: a pivot at the joint, one long box hanging below it
    let limbs = [
        // (x, pivot y, length, thickness, sign, arm)
        (-0.16, 1.0, 1.0, 0.11, 1.0, false),
        (0.16, 1.0, 1.0, 0.11, -1.0, false),
        (-0.36, 1.85, 1.2, 0.08, -1.0, true),
        (0.36, 1.85, 1.2, 0.08, 1.0, true),
    ];
    for (x, y, len, thick, sign, arm) in limbs {
        root.spawn((
            Limb { sign, arm },
            Transform::from_xyz(x, y, 0.0),
            Visibility::default(),
        ))
        .with_children(|pivot| {
            pivot.spawn(skin(
                Transform::from_xyz(0.0, -len / 2.0, 0.0)
                    .with_scale(Vec3::new(thick, len, thick)),
            ));
        });
    }
}

pub fn animate_alien_limbs(
    time: Res<Time>,
    mut aliens: Query<(&Alien, &Transform, &mut AlienGait, &Children)>,
    mut limbs: Query<(&Limb, &mut Transform), Without<Alien>>,
) {
    let dt = time.delta_secs();
    for (alien, tf, mut gait, children) in &mut aliens {
        let dist = gait
            .last
            .map_or(0.0, |p| p.distance(tf.translation));
        gait.last = Some(tf.translation);
        gait.phase = advance_phase(gait.phase, alien.mode, dist, dt);
        let moving = dt > 0.0 && dist / dt > MOVING;
        let amp = amplitude(alien.mode, moving);
        for child in children.iter() {
            if let Ok((limb, mut lt)) = limbs.get_mut(child) {
                // arms swing a little less than legs
                let a = if limb.arm { amp * 0.7 } else { amp };
                lt.rotation = Quat::from_rotation_x(swing_angle(gait.phase, a, limb.sign));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swing_is_bounded_and_antiphase() {
        for i in 0..100 {
            let p = i as f32 * 0.13;
            let a = swing_angle(p, 0.8, 1.0);
            assert!(a.abs() <= 0.8 + 1e-6);
            assert!((a + swing_angle(p, 0.8, -1.0)).abs() < 1e-6);
        }
        assert_eq!(swing_angle(0.0, 0.8, 1.0), 0.0);
    }

    #[test]
    fn hunting_is_faster_and_wider_than_wandering() {
        let hunt = advance_phase(0.0, AlienMode::Hunt, 1.0, 0.25);
        let wander = advance_phase(0.0, AlienMode::Wander, 1.0, 0.25);
        assert!(hunt > wander);
        assert!(amplitude(AlienMode::Hunt, true) > amplitude(AlienMode::Wander, true));
    }

    #[test]
    fn standing_still_sways_slowly() {
        let p = advance_phase(0.0, AlienMode::Investigate, 0.0, 0.5);
        assert!((p - SWAY.0 * 0.5).abs() < 1e-6);
        assert!(amplitude(AlienMode::Hunt, false) < amplitude(AlienMode::Wander, true));
    }

    #[test]
    fn phase_wraps() {
        let p = advance_phase(6.2, AlienMode::Hunt, 2.0, 0.5);
        assert!((0.0..std::f32::consts::TAU).contains(&p));
    }
}
