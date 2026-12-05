//! Scare director: occasional false alarms, vent grates popping open and
//! dead-end startles.
//!
//! The scheduling is a pure state machine (`Director`) so fairness is
//! testable: nothing fires during the opening grace period, scares are always
//! at least `MIN_GAP` seconds apart, each kind has its own cooldown, and none
//! fire while the alien is hunting. The Bevy systems only run in
//! `GameState::Playing`, so Paused/Menu/Settings/Caught/Escaped never scare
//! and the timers freeze with the game.
//!
//! Vents are scare dressing only, not a hiding spot: a second hide option
//! would have to share the locker's `hiding` bookkeeping and the alien's
//! locker-check logic, which isn't worth the risk.

use bevy::prelude::*;

use crate::{audio, map, Alien, AlienMode, Flicker, GameState, Noise, PlayerRoot, RunTimer};

/// No scares during the first seconds of a run.
const GRACE: f32 = 20.0;
/// Minimum seconds between any two scares.
const MIN_GAP: f32 = 18.0;
const FALSE_ALARM_EVERY: (f32, f32) = (45.0, 90.0);
const VENT_EVERY: (f32, f32) = (35.0, 70.0);
const DEAD_END_COOLDOWN: f32 = 30.0;
/// Retry delay after a scare found nowhere to happen.
const RETRY: f32 = 5.0;

/// Radius (m) of the false alarm's noise: the alien must start inside it.
const ALARM_RADIUS: f32 = 7.0;
/// The alarm goes off at least this far from the player.
const ALARM_MIN_FROM_PLAYER: f32 = 9.0;
/// Vents open between these distances from the player.
const VENT_RANGE: (f32, f32) = (3.0, 8.0);
const VENT_LIFETIME: f32 = 6.0;
/// Flashlight dip: factor and seconds.
const SCARE_DIP: (f32, f32) = (0.08, 0.35);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scare {
    FalseAlarm,
    VentOpen,
    DeadEnd,
}

/// What the world looks like to the scheduler this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context {
    /// Seconds since the run began.
    pub run_time: f32,
    /// The player just stepped into a dead-end cell.
    pub entered_dead_end: bool,
    /// The alien is not hunting (scares never pile on top of a chase).
    pub calm: bool,
}

#[derive(Resource, Debug, Clone)]
pub struct Director {
    rng: u32,
    since_scare: f32,
    false_alarm_in: f32,
    vent_in: f32,
    dead_end_in: f32,
}

impl Director {
    pub fn new(seed: u32) -> Self {
        let mut d = Self {
            rng: seed.max(1),
            since_scare: 0.0,
            false_alarm_in: 0.0,
            vent_in: 0.0,
            dead_end_in: 0.0,
        };
        d.false_alarm_in = GRACE + d.range(FALSE_ALARM_EVERY);
        d.vent_in = GRACE + d.range(VENT_EVERY);
        d
    }

    fn next(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng
    }

    fn range(&mut self, (lo, hi): (f32, f32)) -> f32 {
        lo + (self.next() % 10_000) as f32 / 10_000.0 * (hi - lo)
    }

    /// A random index below `n` (`n > 0`).
    pub fn pick(&mut self, n: usize) -> usize {
        self.next() as usize % n
    }

    /// Advance by `dt` seconds; returns the scare to fire now, if any. At most
    /// one scare per call, and the director has already booked it.
    pub fn tick(&mut self, dt: f32, ctx: Context) -> Option<Scare> {
        self.since_scare += dt;
        self.false_alarm_in -= dt;
        self.vent_in -= dt;
        self.dead_end_in -= dt;
        if ctx.run_time < GRACE || self.since_scare < MIN_GAP || !ctx.calm {
            return None;
        }
        let scare = if ctx.entered_dead_end && self.dead_end_in <= 0.0 {
            self.dead_end_in = DEAD_END_COOLDOWN;
            Scare::DeadEnd
        } else if self.false_alarm_in <= 0.0 {
            self.false_alarm_in = self.range(FALSE_ALARM_EVERY);
            Scare::FalseAlarm
        } else if self.vent_in <= 0.0 {
            self.vent_in = self.range(VENT_EVERY);
            Scare::VentOpen
        } else {
            return None;
        };
        self.since_scare = 0.0;
        Some(scare)
    }

    /// The scare found nowhere to happen: undo its booking and try again soon.
    pub fn refund(&mut self, scare: Scare) {
        self.since_scare = MIN_GAP;
        match scare {
            Scare::FalseAlarm => self.false_alarm_in = RETRY,
            Scare::VentOpen => self.vent_in = RETRY,
            Scare::DeadEnd => self.dead_end_in = 0.0,
        }
    }
}

/// An open cell with exactly one open orthogonal neighbour.
pub fn is_dead_end(c: i32, r: i32, wall: impl Fn(i32, i32) -> bool) -> bool {
    if wall(c, r) {
        return false;
    }
    let open = [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .iter()
        .filter(|(dc, dr)| !wall(c + dc, r + dr))
        .count();
    open == 1
}

/// Pick where a false alarm sounds: an open cell inside the alien's hearing
/// radius but far from the player, and not the alien's own cell. `pick`
/// chooses among the candidates.
pub fn false_alarm_spot(
    open_cells: impl Iterator<Item = (i32, i32)>,
    alien: Vec2,
    player: Vec2,
    pick: impl FnOnce(usize) -> usize,
) -> Option<(i32, i32)> {
    let cands: Vec<(i32, i32)> = open_cells
        .filter(|&(c, r)| {
            let (x, z) = map::cell_to_world(c, r);
            let p = Vec2::new(x, z);
            let d = p.distance(alien);
            d > map::SIZE * 0.6
                && d < ALARM_RADIUS - 0.5
                && p.distance(player) >= ALARM_MIN_FROM_PLAYER
        })
        .collect();
    if cands.is_empty() {
        None
    } else {
        Some(cands[pick(cands.len()) % cands.len()])
    }
}

/// Pick a wall face near the player for a vent: (open cell, direction to the
/// wall). Candidates are open cells inside `VENT_RANGE` with a wall neighbour.
pub fn vent_spot(
    open_cells: impl Iterator<Item = (i32, i32)>,
    player: Vec2,
    wall: impl Fn(i32, i32) -> bool,
    pick: impl FnOnce(usize) -> usize,
) -> Option<((i32, i32), (i32, i32))> {
    let mut cands = Vec::new();
    for (c, r) in open_cells {
        let (x, z) = map::cell_to_world(c, r);
        let d = Vec2::new(x, z).distance(player);
        if d < VENT_RANGE.0 || d > VENT_RANGE.1 {
            continue;
        }
        for dir in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            if wall(c + dir.0, r + dir.1) {
                cands.push(((c, r), dir));
            }
        }
    }
    if cands.is_empty() {
        None
    } else {
        Some(cands[pick(cands.len()) % cands.len()])
    }
}

fn open_cells() -> impl Iterator<Item = (i32, i32)> {
    (0..map::H).flat_map(|r| (0..map::W).map(move |c| (c, r))).filter(|&(c, r)| !map::is_wall(c, r))
}

// ----------------------------------------------------------------- bevy glue
#[derive(Resource)]
struct ScareSounds {
    alarm: Handle<AudioSource>,
    vent: Handle<AudioSource>,
    stinger: Handle<AudioSource>,
}

/// A grate that has popped open; despawns when its timer ends.
#[derive(Component)]
struct VentGrate(Timer);

pub struct ScarePlugin;

impl Plugin for ScarePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Director::new(0x5CA2E))
            .add_systems(Startup, load_sounds)
            .add_systems(
                Update,
                (run_director.before(crate::alien_ai), expire_vents)
                    .run_if(in_state(GameState::Playing)),
            );
    }
}

fn load_sounds(mut commands: Commands, mut audio_assets: ResMut<Assets<AudioSource>>) {
    commands.insert_resource(ScareSounds {
        alarm: audio_assets.add(audio::into_source(audio::alarm_bang(0.6))),
        vent: audio_assets.add(audio::into_source(audio::vent_open(0.5))),
        stinger: audio_assets.add(audio::into_source(audio::stinger(0.5))),
    });
}

#[allow(clippy::too_many_arguments)]
fn run_director(
    time: Res<Time>,
    timer: Res<RunTimer>,
    sounds: Res<ScareSounds>,
    mut director: ResMut<Director>,
    mut noise: ResMut<Noise>,
    mut flicker: ResMut<Flicker>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    player_q: Query<&Transform, With<PlayerRoot>>,
    alien_q: Query<(&Alien, &Transform)>,
    mut last_cell: Local<Option<(i32, i32)>>,
) {
    let (Ok(p_t), Ok((alien, a_t))) = (player_q.single(), alien_q.single()) else {
        return;
    };
    // A fresh run starts with a fresh director and a fresh cell memory.
    if timer.0 < 0.2 {
        *director = Director::new(0x5CA2E);
        *last_cell = None;
    }
    let cell = map::world_to_cell(p_t.translation.x, p_t.translation.z);
    let entered_dead_end =
        *last_cell != Some(cell) && is_dead_end(cell.0, cell.1, map::is_wall);
    *last_cell = Some(cell);

    let ctx = Context {
        run_time: timer.0,
        entered_dead_end,
        calm: alien.mode != AlienMode::Hunt,
    };
    let Some(scare) = director.tick(time.delta_secs(), ctx) else {
        return;
    };
    let player = Vec2::new(p_t.translation.x, p_t.translation.z);
    let alien_xz = Vec2::new(a_t.translation.x, a_t.translation.z);

    match scare {
        Scare::DeadEnd => {
            audio::play_sfx(&mut commands, &sounds.stinger);
            flicker.factor = SCARE_DIP.0;
            flicker.next_in = SCARE_DIP.1;
        }
        Scare::FalseAlarm => {
            let spot = false_alarm_spot(open_cells(), alien_xz, player, |n| director.pick(n));
            let Some((c, r)) = spot else {
                director.refund(scare);
                return;
            };
            let (x, z) = map::cell_to_world(c, r);
            noise.0.push((Vec2::new(x, z), ALARM_RADIUS));
            audio::play_sfx(&mut commands, &sounds.alarm);
        }
        Scare::VentOpen => {
            let spot = vent_spot(open_cells(), player, map::is_wall, |n| director.pick(n));
            let Some(((c, r), (dc, dr))) = spot else {
                director.refund(scare);
                return;
            };
            let (x, z) = map::cell_to_world(c, r);
            let face = map::SIZE * 0.5 - 0.04;
            let size = if dc != 0 {
                Vec3::new(0.06, 0.6, 1.1)
            } else {
                Vec3::new(1.1, 0.6, 0.06)
            };
            commands.spawn((
                Mesh3d(meshes.add(Cuboid::new(size.x, size.y, size.z))),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::srgb(0.03, 0.03, 0.03),
                    emissive: LinearRgba::rgb(0.25, 0.02, 0.0),
                    ..default()
                })),
                Transform::from_xyz(x + dc as f32 * face, 2.2, z + dr as f32 * face),
                VentGrate(Timer::from_seconds(VENT_LIFETIME, TimerMode::Once)),
            ));
            audio::play_sfx(&mut commands, &sounds.vent);
            flicker.factor = SCARE_DIP.0;
            flicker.next_in = SCARE_DIP.1 * 0.5;
        }
    }
}

fn expire_vents(
    time: Res<Time>,
    mut commands: Commands,
    mut vents: Query<(Entity, &mut VentGrate)>,
) {
    for (e, mut v) in &mut vents {
        if v.0.tick(time.delta()).is_finished() {
            commands.entity(e).despawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calm(run_time: f32) -> Context {
        Context { run_time, entered_dead_end: false, calm: true }
    }

    /// Drive a director for `secs` of calm play, returning (time, scare).
    fn simulate(seed: u32, secs: f32) -> Vec<(f32, Scare)> {
        let mut d = Director::new(seed);
        let mut out = Vec::new();
        let mut t = 0.0;
        while t < secs {
            t += 0.1;
            if let Some(s) = d.tick(0.1, calm(t)) {
                out.push((t, s));
            }
        }
        out
    }

    #[test]
    fn nothing_during_grace_period() {
        for seed in 1..50 {
            let first = simulate(seed, 600.0).first().map(|s| s.0);
            assert!(first.is_none_or(|t| t >= GRACE), "seed {seed}: {first:?}");
        }
    }

    #[test]
    fn scares_respect_minimum_gap_and_do_happen() {
        let mut total = 0;
        for seed in 1..50 {
            let fired = simulate(seed, 900.0);
            total += fired.len();
            for w in fired.windows(2) {
                assert!(w[1].0 - w[0].0 >= MIN_GAP - 0.2, "{w:?}");
            }
        }
        assert!(total > 100, "director is too quiet: {total}");
    }

    #[test]
    fn deterministic_for_a_seed() {
        assert_eq!(simulate(7, 300.0), simulate(7, 300.0));
    }

    #[test]
    fn never_fires_while_hunted() {
        let mut d = Director::new(3);
        for i in 0..6000 {
            let ctx = Context { run_time: 50.0 + i as f32 * 0.1, entered_dead_end: true, calm: false };
            assert_eq!(d.tick(0.1, ctx), None);
        }
        // ...and fires promptly once the chase ends.
        let ctx = Context { run_time: 700.0, entered_dead_end: true, calm: true };
        assert_eq!(d.tick(0.1, ctx), Some(Scare::DeadEnd));
    }

    #[test]
    fn dead_end_has_a_cooldown() {
        let mut d = Director::new(9);
        let ctx = Context { run_time: 100.0, entered_dead_end: true, calm: true };
        d.tick(MIN_GAP, Context { calm: true, ..Default::default() });
        assert_eq!(d.tick(0.1, ctx), Some(Scare::DeadEnd));
        // Past the minimum gap but inside the dead-end cooldown: not again.
        assert_ne!(d.tick(MIN_GAP + 1.0, ctx), Some(Scare::DeadEnd));
    }

    #[test]
    fn refund_retries_soon_without_a_long_gap() {
        let mut d = Director::new(5);
        d.false_alarm_in = 0.0;
        let s = d.tick(MIN_GAP, calm(100.0));
        assert_eq!(s, Some(Scare::FalseAlarm));
        d.refund(Scare::FalseAlarm);
        assert_eq!(d.tick(RETRY + 0.1, calm(110.0)), Some(Scare::FalseAlarm));
    }

    fn grid<'a>(rows: &'a [&'a str]) -> impl Fn(i32, i32) -> bool + 'a {
        move |c, r| {
            rows.get(r as usize)
                .and_then(|row| row.as_bytes().get(c as usize))
                .is_none_or(|&b| b == b'#')
        }
    }

    #[test]
    fn dead_end_detection() {
        let rows = ["#####", "#...#", "###.#", "#####"];
        let w = grid(&rows);
        assert!(is_dead_end(1, 1, &w), "corridor end");
        assert!(is_dead_end(3, 2, &w), "stub");
        assert!(!is_dead_end(2, 1, &w), "corridor middle");
        assert!(!is_dead_end(3, 1, &w), "corner has two exits");
        assert!(!is_dead_end(0, 0, &w), "walls are not dead ends");
        // A fully enclosed cell has no exit at all, so it is not a dead end.
        assert!(!is_dead_end(0, 0, |c, r| !(c == 0 && r == 0)));
    }

    #[test]
    fn false_alarm_is_near_alien_and_far_from_player() {
        let alien = Vec2::ZERO;
        let player = Vec2::new(30.0, 0.0);
        let spot = false_alarm_spot(open_cells(), alien, player, |_| 0);
        if let Some((c, r)) = spot {
            let (x, z) = map::cell_to_world(c, r);
            let p = Vec2::new(x, z);
            assert!(p.distance(alien) < ALARM_RADIUS);
            assert!(p.distance(player) >= ALARM_MIN_FROM_PLAYER);
        }
        // Player standing on every candidate leaves none.
        assert!(false_alarm_spot(open_cells(), alien, alien, |_| 0).is_none());
    }

    #[test]
    fn vent_spot_is_on_a_wall_within_range() {
        let player = Vec2::new(map::cell_to_world(1, 1).0, map::cell_to_world(1, 1).1);
        if let Some(((c, r), (dc, dr))) = vent_spot(open_cells(), player, map::is_wall, |_| 0) {
            assert!(!map::is_wall(c, r));
            assert!(map::is_wall(c + dc, r + dr));
            let (x, z) = map::cell_to_world(c, r);
            let d = Vec2::new(x, z).distance(player);
            assert!((VENT_RANGE.0..=VENT_RANGE.1).contains(&d));
        }
    }
}
