//! DERELICT: a first-person alien horror game on a dying ship.
//!
//! The world, textures and audio are all generated at startup; there are no
//! binary assets. This file owns the play loop (player, alien, pickups, UI).
//! The map, the synthesized sounds, the generated render assets and the
//! quality presets each live in their own module.

// Bevy systems declare their data access as a query type; the alternation of
// component filters is the API, not accidental complexity.
#![allow(clippy::type_complexity)]

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

mod alien_model;
mod assets;
mod audio;
mod map;
mod perf;
mod quality;
mod save;
mod scares;
mod settings;

use assets::{MaterialBank, MeshBank};
use audio::SoundBank;
use quality::Quality;

// ------------------------------------------------------------------- gameplay
const EYE_HEIGHT: f32 = 1.55;
const WALK_SPEED: f32 = 4.0;
const SPRINT_SPEED: f32 = 6.5;
const STAMINA_MAX: f32 = 5.0;
const STAMINA_DRAIN_PER_SEC: f32 = 1.0;
const STAMINA_RECOVER_PER_SEC: f32 = 1.5;
/// Share of `STAMINA_MAX` that must be recovered before sprint unlocks again
/// after exhaustion.
const SPRINT_RESUME_FRACTION: f32 = 0.2;
const PLAYER_RADIUS: f32 = 0.45;
const MOUSE_SENS: f32 = 0.0022;

const SNEAK_SPEED: f32 = 2.0;
const SNEAK_EYE_HEIGHT: f32 = 1.2;

const PICKUP_DIST: f32 = 1.4;
const CELLS_TO_WIN: u32 = 3;
const POD_RADIUS: f32 = 2.2;

const ALIEN_SIGHT: f32 = 14.0;
/// How far it notices you when your flashlight is off.
const ALIEN_SIGHT_DARK: f32 = 6.0;
const ALIEN_INVESTIGATE_SPEED: f32 = 2.4;
const ALIEN_SEARCH_SECS: f32 = 3.5;
/// Chance it opens the locker you are hiding in when it reaches your cell.
const ALIEN_LOCKER_CHECK: f32 = 0.5;
const ALIEN_WANDER_SPEED: f32 = 1.4;
const ALIEN_HUNT_SPEED: f32 = 3.4;
const ALIEN_CATCH_DIST: f32 = 1.1;
const ALIEN_GIVE_UP: f32 = 18.0;
const ALIEN_LOSE_TRACK_SECS: f32 = 10.0;

/// Longest simulation step. After a hitch the world slows down instead of
/// letting an actor move farther than a wall is thick in a single frame.
const MAX_STEP: f32 = 0.05;

const FLASHLIGHT_LUMENS: f32 = 420_000.0;
/// Seconds of light in a full battery.
const BATTERY_SECS: f32 = 120.0;
/// Below this charge the beam starts to dim.
const BATTERY_DIM_BELOW: f32 = 0.25;
const BATTERY_PICKUP: f32 = 0.5;

/// How far the alien hears you move (metres). Sneaking is silent.
const NOISE_WALK: f32 = 4.5;
const NOISE_SPRINT: f32 = 10.0;
const NOISE_THROW: f32 = 16.0;

const CANS_START: u32 = 1;
const CANS_MAX: u32 = 5;
const THROW_SPEED: f32 = 13.0;
const GRAVITY: f32 = 14.0;
const CAN_RADIUS: f32 = 0.1;

const HIDE_REACH: f32 = 2.2;
const DOOR_PROMPT_DIST: f32 = 4.5;

/// True when any of the nine sample points of a body's collision square
/// satisfies `hit`.
fn footprint_hits(x: f32, z: f32, hit: impl Fn(f32, f32) -> bool) -> bool {
    for dx in [-PLAYER_RADIUS, 0.0, PLAYER_RADIUS] {
        for dz in [-PLAYER_RADIUS, 0.0, PLAYER_RADIUS] {
            if hit(x + dx, z + dz) {
                return true;
            }
        }
    }
    false
}

/// True when a body's collision square overlaps a wall. The alien walks
/// through security doors, so only the player's version adds them.
fn blocked(x: f32, z: f32) -> bool {
    footprint_hits(x, z, map::is_wall_at_world)
}

/// `blocked`, plus the security door until the keycard is found.
fn player_blocked(x: f32, z: f32, has_keycard: bool) -> bool {
    blocked(x, z) || (!has_keycard && footprint_hits(x, z, map::is_door_at_world))
}

/// How far the alien hears the player this frame. Only actual movement counts.
fn move_noise(moved: bool, sprinting: bool, sneaking: bool) -> f32 {
    if !moved || sneaking {
        0.0
    } else if sprinting {
        NOISE_SPRINT
    } else {
        NOISE_WALK
    }
}

/// Fraction of full brightness at a given charge: full above the dim
/// threshold, a fading ember below it, dark at zero.
fn light_level(battery: f32) -> f32 {
    if battery <= 0.0 {
        0.0
    } else {
        0.2 + 0.8 * (battery / BATTERY_DIM_BELOW).min(1.0)
    }
}

fn drain_battery(battery: f32, dt: f32) -> f32 {
    (battery - dt / BATTERY_SECS).max(0.0)
}

/// One step of a thrown can. It lands on a wall, the floor or the ceiling.
struct Flight {
    pos: Vec3,
    vel: Vec3,
    landed: bool,
}

fn fly(pos: Vec3, vel: Vec3, dt: f32) -> Flight {
    let vel = vel - Vec3::Y * GRAVITY * dt;
    let next = pos + vel * dt;
    if map::is_wall_at_world(next.x, next.z) {
        return Flight { pos, vel, landed: true };
    }
    if next.y <= CAN_RADIUS || next.y >= map::WALL_H - CAN_RADIUS {
        let y = next.y.clamp(CAN_RADIUS, map::WALL_H - CAN_RADIUS);
        return Flight {
            pos: Vec3::new(next.x, y, next.z),
            vel,
            landed: true,
        };
    }
    Flight { pos: next, vel, landed: false }
}

/// Is the alien close enough, with a clear view, to see the player?
fn alien_watching(alien: Vec3, player: Vec3) -> bool {
    alien.distance(player) < ALIEN_SIGHT && has_los(alien, player)
}

fn has_los(a: Vec3, b: Vec3) -> bool {
    map::has_los(a.xz(), b.xz())
}

/// Horizontal distance to the pod. The pod's beacon light sits above the floor,
/// so a 3D distance would make its radius shrink with the light's height.
fn pod_distance(player: Vec3, pod: Vec3) -> f32 {
    Vec2::new(player.x - pod.x, player.z - pod.z).length()
}

// ------------------------------------------------------------------game state
#[derive(States, Default, Debug, Clone, PartialEq, Eq, Hash)]
enum GameState {
    /// Title screen; the world is built but frozen.
    #[default]
    Menu,
    Playing,
    /// Esc pressed: the world is frozen and the cursor is free.
    Paused,
    /// Settings screen, opened with O from the title or pause screen.
    Settings,
    Caught,
    Escaped,
}

/// What Esc does in each state.
#[derive(Debug, PartialEq, Eq)]
enum EscapeAction {
    Pause,
    Resume,
    ReleaseCursor,
}

fn escape_action(state: &GameState) -> EscapeAction {
    match state {
        GameState::Playing => EscapeAction::Pause,
        GameState::Paused => EscapeAction::Resume,
        GameState::Menu | GameState::Settings | GameState::Caught | GameState::Escaped => {
            EscapeAction::ReleaseCursor
        }
    }
}

// ------------------------------------------------------------------ components
#[derive(Component)]
struct PlayerRoot {
    yaw: f32,
    pitch: f32,
    bob: f32,
    stamina: f32,
    sprint_exhausted: bool,
    /// 0..=1 flashlight charge.
    battery: f32,
    light_on: bool,
    cans: u32,
    /// Where to stand again when leaving the locker; Some while hidden.
    hiding: Option<Vec3>,
}

impl PlayerRoot {
    fn new() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            bob: 0.0,
            stamina: STAMINA_MAX,
            sprint_exhausted: false,
            battery: 1.0,
            light_on: true,
            cans: CANS_START,
            hiding: None,
        }
    }

    /// The beam is actually shining: switched on, charged, and not shut in a locker.
    fn light_lit(&self) -> bool {
        self.light_on && self.battery > 0.0 && self.hiding.is_none()
    }
}

#[derive(Component)]
struct HeadCam;

#[derive(Component)]
struct Flashlight;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlienMode {
    Wander,
    /// Heard something: walks to `target`, then searches there for a while.
    Investigate,
    Hunt,
}

#[derive(Component)]
struct Alien {
    mode: AlienMode,
    target: (i32, i32),
    // seconds since the alien last had line of sight on the player while hunting
    lost_for: f32,
    /// Seconds of searching left once an investigation reaches its cell.
    search: Option<f32>,
}

impl Alien {
    fn new(mode: AlienMode, target: (i32, i32)) -> Self {
        Self {
            mode,
            target,
            lost_for: 0.0,
            search: None,
        }
    }

    fn investigate(&mut self, cell: (i32, i32)) {
        self.mode = AlienMode::Investigate;
        self.target = cell;
        self.search = None;
    }
}

/// Hunt/wander switching. A hunt keeps pursuing along the grid path for
/// ALIEN_LOSE_TRACK_SECS after losing sight, then gives up.
fn track_player(alien: &mut Alien, sight: f32, dist: f32, los: bool, dt: f32) {
    match alien.mode {
        AlienMode::Wander | AlienMode::Investigate => {
            if dist < sight && los {
                alien.mode = AlienMode::Hunt;
                alien.lost_for = 0.0;
                alien.search = None;
            }
        }
        AlienMode::Hunt => {
            alien.lost_for = if los { 0.0 } else { alien.lost_for + dt };
            if dist > ALIEN_GIVE_UP || alien.lost_for > ALIEN_LOSE_TRACK_SECS {
                alien.mode = AlienMode::Wander;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickupKind {
    Cell,
    Battery,
    Can,
    Keycard,
}

impl PickupKind {
    fn from_tile(tile: char) -> Option<Self> {
        match tile {
            'C' => Some(Self::Cell),
            'B' => Some(Self::Battery),
            'T' => Some(Self::Can),
            'K' => Some(Self::Keycard),
            _ => None,
        }
    }
}

#[derive(Component)]
struct Pickup(PickupKind);

/// Hiding spot. Static scenery, never respawned.
#[derive(Component)]
struct Locker;

/// Security door: solid to the player until the keycard is found.
#[derive(Component)]
struct Door;

/// A thrown can in flight.
#[derive(Component)]
struct Thrown {
    vel: Vec3,
}

#[derive(Component)]
struct PodLight;

#[derive(Component)]
struct HudCells;

#[derive(Component)]
struct HudStamina {
    displayed_level: u8,
}

#[derive(Component)]
struct HudBattery {
    displayed: (u8, bool),
}

#[derive(Component)]
struct HudItems {
    displayed: (u32, bool),
}

#[derive(Component)]
struct HudTime {
    displayed_secs: u32,
}

#[derive(Component)]
struct HudObjective;

#[derive(Component)]
struct HudPrompt;

/// Dark bars with a slit between them, shown while hidden in a locker.
#[derive(Component)]
struct HiddenOverlay;

// Despawned & respawned when a round restarts.
#[derive(Component)]
struct Round;

// End-of-round UI.
#[derive(Component)]
struct Message;

// -------------------------------------------------------------------- resources
#[derive(Resource)]
struct Rng {
    state: u64,
}

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }
    fn roll(&mut self) -> f32 {
        (self.next() % 10_000) as f32 / 10_000.0
    }
}

#[derive(Resource, Default)]
struct Collected(u32);

#[derive(Resource, Default)]
struct Keycard(bool);

/// Seconds of the current run.
#[derive(Resource, Default)]
struct RunTimer(f32);

#[derive(Resource)]
struct BestTime(Option<f32>);

/// Sounds made this frame as (position on the XZ plane, audible radius). The
/// alien drains it every frame.
#[derive(Resource, Default)]
struct Noise(Vec<(Vec2, f32)>);

#[derive(Resource)]
struct Pulse(Timer);

/// The flashlight's brown-out/strobe state. It is deliberately time driven:
/// rolling random numbers every frame turned the light into a 60 Hz strobe and
/// marked the light as changed (re-extracted, re-uploaded) on every frame.
#[derive(Resource)]
struct Flicker {
    next_in: f32,
    /// Brown-out / strobe multiplier on the flashlight's intensity.
    factor: f32,
}

// ----------------------------------------------------------------------- app
fn main() {
    let quality = Quality::from_env();
    info!("quality preset: {}", quality.name());

    App::new()
        .insert_resource(ClearColor(Color::BLACK))
        .insert_resource(GlobalAmbientLight {
            brightness: 6.0,
            ..default()
        })
        .insert_resource(quality.shadow_map())
        .insert_resource(quality)
        .insert_resource(Rng {
            state: 0x853C_49E6_748F_EA28,
        })
        .insert_resource(Pulse(Timer::from_seconds(1.2, TimerMode::Repeating)))
        .insert_resource(Flicker {
            next_in: 3.0,
            factor: 1.0,
        })
        .insert_resource(BestTime(save::load()))
        .add_plugins(settings::SettingsPlugin)
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "DERELICT".into(),
                resolution: quality.window_size().into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(perf::PerfPlugin)
        .add_plugins(scares::ScarePlugin)
        .init_state::<GameState>()
        .init_resource::<Collected>()
        .init_resource::<Keycard>()
        .init_resource::<RunTimer>()
        .init_resource::<Noise>()
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                player_look,
                // Everything that makes noise runs first, so alien_ai hears it
                // on the frame it happens.
                player_move.before(alien_ai),
                throw_can.before(alien_ai),
                fly_cans.before(alien_ai),
                interact,
                flashlight_flicker,
                flashlight_update,
                // pod_check runs first so alien_ai can see a pending escape.
                alien_ai.after(pod_check),
                rotate_pickups,
                pickups,
                pod_check,
                ambience,
                tick_timer,
                hud_update,
                prompt_update,
            )
                .run_if(in_state(GameState::Playing)),
        )
        .add_systems(
            Update,
            (grab_cursor_on_click, handle_escape, resume_on_click),
        )
        .add_systems(Update, alien_model::animate_alien_limbs)
        .add_systems(Update, start_from_menu.run_if(in_state(GameState::Menu)))
        .add_systems(OnEnter(GameState::Menu), show_menu)
        .add_systems(OnExit(GameState::Menu), clear_messages)
        .add_systems(
            Update,
            restart_game.run_if(in_state(GameState::Caught).or_else(in_state(GameState::Escaped))),
        )
        .add_systems(OnEnter(GameState::Paused), show_paused)
        .add_systems(OnExit(GameState::Paused), clear_messages)
        .add_systems(OnEnter(GameState::Caught), show_caught)
        .add_systems(OnEnter(GameState::Escaped), show_escaped)
        .run();
}

// ----------------------------------------------------------------------- setup
fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut audio_assets: ResMut<Assets<AudioSource>>,
    quality: Res<Quality>,
) {
    // Build the pathfinding tables during loading, not during the first chase.
    map::warm();
    map::select_next(true);

    let (mesh_bank, mats) = assets::build(&mut images, &mut meshes, &mut materials);
    let sounds = SoundBank::load(&mut audio_assets);

    // --- static environment (never respawned) -------------------------------
    build_environment(&mut commands, &mesh_bank, &mats);
    build_layout_props(&mut commands, &mesh_bank, &mats);

    // --- round entities -----------------------------------------------------
    spawn_player(&mut commands, &quality);
    spawn_alien(&mut commands, &mesh_bank, &mats);
    spawn_pickups(&mut commands, &mesh_bank, &mats);
    spawn_door(&mut commands, &mesh_bank, &mats);

    // --- HUD ----------------------------------------------------------------
    spawn_hud(&mut commands);

    // --- ambience loop -------------------------------------------------------
    commands.spawn((
        AudioPlayer::new(sounds.drone.clone()),
        PlaybackSettings::LOOP,
    ));

    commands.insert_resource(sounds);
    commands.insert_resource(mesh_bank);
    commands.insert_resource(mats);
}

fn build_environment(commands: &mut Commands, mesh_bank: &MeshBank, mats: &MaterialBank) {
    // floor + ceiling slabs
    let w = map::W as f32 * map::SIZE;
    let h = map::H as f32 * map::SIZE;
    for (y, mat) in [
        (-0.15, mats.floor.clone()),
        (map::WALL_H + 0.15, mats.ceiling.clone()),
    ] {
        commands.spawn((
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mat),
            Transform::from_xyz(0.0, y, 0.0).with_scale(Vec3::new(w, 0.3, h)),
        ));
    }

    // All wall faces in one entity. Splitting the ship into 195 wall cubes cost
    // a draw call and a transform per tile, in the main pass and again in the
    // flashlight's shadow pass, and most of those faces were sealed inside
    // solid walls.
    commands.spawn((
        Mesh3d(mesh_bank.walls.clone()),
        MeshMaterial3d(mats.wall.clone()),
        Transform::default(),
    ));

}

/// Everything in the ship that depends on the chosen layout and is not the
/// merged wall mesh: tagged `Round` so a restart can swap the layout.
fn build_layout_props(commands: &mut Commands, mesh_bank: &MeshBank, mats: &MaterialBank) {
    // sparse red emergency lights
    let mut placed = 0;
    for r in 0..map::H {
        for c in 0..map::W {
            if !map::is_wall(c, r) && (c * 7 + r * 13) % 9 == 0 && placed < 10 {
                let (x, z) = map::cell_to_world(c, r);
                commands.spawn((
                    PointLight {
                        color: Color::srgb(1.0, 0.08, 0.05),
                        intensity: 12_000.0,
                        range: 9.0,
                        ..default()
                    },
                    Transform::from_xyz(x, map::WALL_H - 0.35, z),
                    Round,
                ));
                placed += 1;
            }
        }
    }

    // escape pod: doorframe + beacon light
    if let Some(&(c, r)) = map::find_all('E').first() {
        let (x, z) = map::cell_to_world(c, r);
        for offset in [-1.1, 1.1] {
            commands.spawn((
                Mesh3d(mesh_bank.unit_box.clone()),
                MeshMaterial3d(mats.pod.clone()),
                Transform::from_xyz(x + offset, 1.5, z).with_scale(Vec3::new(0.3, 3.0, 0.3)),
                Round,
            ));
        }
        commands.spawn((
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mats.pod.clone()),
            Transform::from_xyz(x, 2.9, z).with_scale(Vec3::new(2.5, 0.3, 0.5)),
            Round,
        ));
        commands.spawn((
            PointLight {
                color: Color::srgb(1.0, 0.15, 0.1),
                intensity: 25_000.0,
                range: 14.0,
                ..default()
            },
            Transform::from_xyz(x, 2.2, z),
            PodLight,
            Round,
        ));
    }

    // lockers, pushed against the nearest wall of their cell
    for (c, r) in map::find_all('L') {
        let (x, z) = map::cell_to_world(c, r);
        let toward_wall = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .into_iter()
            .find(|&(dc, dr)| map::is_wall(c + dc, r + dr))
            .unwrap_or((0, 0));
        let pos = Vec3::new(
            x + toward_wall.0 as f32 * LOCKER_OFFSET,
            0.0,
            z + toward_wall.1 as f32 * LOCKER_OFFSET,
        );
        // The wide face looks away from the wall.
        let size = if toward_wall.0 != 0 {
            Vec3::new(0.8, 2.0, 1.0)
        } else {
            Vec3::new(1.0, 2.0, 0.8)
        };
        commands.spawn((
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mats.locker.clone()),
            Transform::from_translation(pos + Vec3::Y).with_scale(size),
            Locker,
            Round,
        ));
    }
}

/// Where a locker stands relative to the middle of its cell.
const LOCKER_OFFSET: f32 = 1.2;

fn spawn_player(commands: &mut Commands, quality: &Quality) {
    let (c, r) = map::find_all('S').first().copied().unwrap_or((1, 1));
    let (x, z) = map::cell_to_world(c, r);

    commands
        .spawn((
            PlayerRoot::new(),
            Transform::from_xyz(x, 0.0, z),
            // Children carry meshes and a light, so the root needs visibility
            // for their inherited visibility to be well formed.
            Visibility::default(),
            Round,
        ))
        .with_children(|root| {
            root.spawn((
                Camera3d::default(),
                quality.msaa(),
                Transform::from_xyz(0.0, EYE_HEIGHT, 0.0),
                HeadCam,
            ))
            .with_children(|cam| {
                cam.spawn((
                    SpotLight {
                        color: Color::srgb(1.0, 0.95, 0.85),
                        intensity: FLASHLIGHT_LUMENS,
                        range: 26.0,
                        inner_angle: 0.35,
                        outer_angle: 0.55,
                        shadow_maps_enabled: quality.flashlight_shadows(),
                        ..default()
                    },
                    Transform::from_xyz(0.22, -0.18, 0.0)
                        .with_rotation(Quat::from_rotation_x(-0.05)),
                    Flashlight,
                ));
            });
        });
}

fn spawn_alien(commands: &mut Commands, mesh_bank: &MeshBank, mats: &MaterialBank) {
    let (c, r) = map::find_all('A').first().copied().unwrap_or((5, 5));
    let (x, z) = map::cell_to_world(c, r);

    commands
        .spawn((
            Alien::new(AlienMode::Wander, (c, r)),
            alien_model::AlienGait::default(),
            Transform::from_xyz(x, 0.0, z),
            Visibility::default(),
            Round,
        ))
        .with_children(|root| {
            alien_model::spawn_body(root, mesh_bank, mats);
            // faint red glow so you can glimpse it in the dark
            root.spawn((
                PointLight {
                    color: Color::srgb(0.9, 0.05, 0.05),
                    intensity: 2_500.0,
                    range: 5.0,
                    ..default()
                },
                Transform::from_xyz(0.0, 1.6, 0.0),
            ));
        });
}

fn spawn_pickups(commands: &mut Commands, mesh_bank: &MeshBank, mats: &MaterialBank) {
    for (c, r) in (0..map::H).flat_map(|r| (0..map::W).map(move |c| (c, r))) {
        let Some(kind) = PickupKind::from_tile(map::cell(c, r)) else {
            continue;
        };
        let (x, z) = map::cell_to_world(c, r);
        // (material, size, light colour, light intensity)
        let (mat, scale, glow, lumens) = match kind {
            PickupKind::Cell => (
                &mats.cell,
                Vec3::splat(0.28),
                Color::srgb(0.3, 1.0, 1.0),
                7_000.0,
            ),
            PickupKind::Battery => (
                &mats.battery,
                Vec3::new(0.16, 0.34, 0.16),
                Color::srgb(1.0, 0.9, 0.3),
                3_000.0,
            ),
            PickupKind::Can => (
                &mats.can,
                Vec3::new(0.16, 0.24, 0.16),
                Color::srgb(0.8, 0.85, 0.9),
                0.0,
            ),
            PickupKind::Keycard => (
                &mats.keycard,
                Vec3::new(0.34, 0.5, 0.04),
                Color::srgb(1.0, 0.3, 0.8),
                6_000.0,
            ),
        };
        let mut e = commands.spawn((
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mat.clone()),
            Transform::from_xyz(x, PICKUP_HEIGHT, z).with_scale(scale),
            Pickup(kind),
            Round,
        ));
        if lumens > 0.0 {
            e.with_children(|p| {
                p.spawn((
                    PointLight {
                        color: glow,
                        intensity: lumens,
                        range: 7.0,
                        ..default()
                    },
                    // The parent is scaled down: 0.7 m above it in world units.
                    Transform::from_xyz(0.0, 0.7 / scale.y, 0.0),
                ));
            });
        }
    }
}

const PICKUP_HEIGHT: f32 = 0.9;

/// The red glass door across the corridor that leads to the pod wing.
fn spawn_door(commands: &mut Commands, mesh_bank: &MeshBank, mats: &MaterialBank) {
    for (c, r) in map::find_all('D') {
        let (x, z) = map::cell_to_world(c, r);
        // A corridor running east-west is closed by a slab across it.
        let east_west = !map::is_wall(c + 1, r) || !map::is_wall(c - 1, r);
        let size = if east_west {
            Vec3::new(0.2, map::WALL_H, map::SIZE)
        } else {
            Vec3::new(map::SIZE, map::WALL_H, 0.2)
        };
        commands.spawn((
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mats.door.clone()),
            Transform::from_xyz(x, map::WALL_H * 0.5, z).with_scale(size),
            Door,
            Round,
        ));
    }
}

/// One line of HUD text pinned to a screen position.
fn hud_line<'a>(
    commands: &'a mut Commands,
    text: impl Into<String>,
    size: f32,
    color: Color,
    node: Node,
) -> EntityCommands<'a> {
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            ..node
        },
        Text::new(text),
        TextFont {
            font_size: FontSize::Px(size),
            ..default()
        },
        TextColor(color),
    ))
}

fn spawn_hud(commands: &mut Commands) {
    let left = |top: f32| Node {
        left: Val::Px(16.0),
        top: Val::Px(top),
        ..default()
    };
    hud_line(
        commands,
        format!("CELLS 0/{CELLS_TO_WIN}"),
        22.0,
        Color::srgb(0.7, 0.85, 0.9),
        left(14.0),
    )
    .insert(HudCells);
    hud_line(
        commands,
        stamina_label(STAMINA_MAX),
        16.0,
        Color::srgb(0.65, 0.85, 0.75),
        left(44.0),
    )
    .insert(HudStamina { displayed_level: 10 });
    hud_line(
        commands,
        battery_label(1.0, true),
        16.0,
        Color::srgb(0.95, 0.9, 0.55),
        left(66.0),
    )
    .insert(HudBattery {
        displayed: (10, true),
    });
    hud_line(
        commands,
        items_label(CANS_START, false),
        16.0,
        Color::srgb(0.8, 0.82, 0.88),
        left(88.0),
    )
    .insert(HudItems {
        displayed: (CANS_START, false),
    });
    hud_line(
        commands,
        format!("TIME {}", save::format_time(0.0)),
        20.0,
        Color::srgb(0.7, 0.85, 0.9),
        Node {
            right: Val::Px(16.0),
            top: Val::Px(14.0),
            ..default()
        },
    )
    .insert(HudTime { displayed_secs: 0 });
    hud_line(
        commands,
        objective_text(0, false),
        18.0,
        Color::srgb(0.9, 0.85, 0.6),
        Node {
            left: Val::Px(16.0),
            bottom: Val::Px(36.0),
            ..default()
        },
    )
    .insert(HudObjective);
    hud_line(
        commands,
        "WASD move · SHIFT sprint · CTRL sneak · F light · Q throw can · E hide",
        14.0,
        Color::srgba(0.7, 0.75, 0.8, 0.6),
        Node {
            left: Val::Px(16.0),
            bottom: Val::Px(14.0),
            ..default()
        },
    );

    // context prompt, centred low on the screen
    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(90.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            ..default()
        })
        .with_children(|p| {
            p.spawn((
                Text::new(""),
                TextFont {
                    font_size: FontSize::Px(20.0),
                    ..default()
                },
                TextColor(Color::srgb(0.95, 0.9, 0.7)),
                HudPrompt,
            ));
        });

    // locker view: two black bars leave a slit to look through
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::SpaceBetween,
                ..default()
            },
            Visibility::Hidden,
            HiddenOverlay,
        ))
        .with_children(|p| {
            for _ in 0..2 {
                p.spawn((
                    Node {
                        width: Val::Percent(100.0),
                        height: Val::Percent(44.0),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.94)),
                ));
            }
        });
}

// ---------------------------------------------------------------------- cursor
fn grab_cursor_on_click(
    mouse: Res<ButtonInput<MouseButton>>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    if mouse.just_pressed(MouseButton::Left) {
        if let Ok(mut c) = cursors.single_mut() {
            c.grab_mode = CursorGrabMode::Confined;
            c.visible = false;
        }
    }
}

fn set_cursor_grabbed(cursors: &mut Query<&mut CursorOptions, With<PrimaryWindow>>, grabbed: bool) {
    if let Ok(mut c) = cursors.single_mut() {
        c.grab_mode = if grabbed {
            CursorGrabMode::Confined
        } else {
            CursorGrabMode::None
        };
        c.visible = !grabbed;
    }
}

/// Esc pauses (and frees the cursor) mid-round, resumes from the pause screen,
/// and just frees the cursor on the end screens.
fn handle_escape(
    kb: Res<ButtonInput<KeyCode>>,
    state: Res<State<GameState>>,
    mut next: ResMut<NextState<GameState>>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    if !kb.just_pressed(KeyCode::Escape) {
        return;
    }
    match escape_action(state.get()) {
        EscapeAction::Pause => {
            next.set(GameState::Paused);
            set_cursor_grabbed(&mut cursors, false);
        }
        EscapeAction::Resume => {
            next.set(GameState::Playing);
            set_cursor_grabbed(&mut cursors, true);
        }
        EscapeAction::ReleaseCursor => set_cursor_grabbed(&mut cursors, false),
    }
}

/// Clicking the pause screen resumes; grab_cursor_on_click recaptures the cursor.
fn resume_on_click(
    mouse: Res<ButtonInput<MouseButton>>,
    state: Res<State<GameState>>,
    mut next: ResMut<NextState<GameState>>,
) {
    if mouse.just_pressed(MouseButton::Left) && *state.get() == GameState::Paused {
        next.set(GameState::Playing);
    }
}

// ---------------------------------------------------------------------- player
fn player_look(
    settings: Res<settings::Settings>,
    motion: Res<AccumulatedMouseMotion>,
    cursors: Query<&CursorOptions, With<PrimaryWindow>>,
    mut root_q: Query<(&mut PlayerRoot, &mut Transform), Without<Camera3d>>,
    mut cam_q: Query<&mut Transform, (With<Camera3d>, Without<PlayerRoot>)>,
) {
    let Ok((mut player, mut root_t)) = root_q.single_mut() else {
        return;
    };
    // Only look around while the cursor is grabbed (Esc releases it).
    if cursors
        .single()
        .is_ok_and(|c| c.grab_mode == CursorGrabMode::None)
    {
        return;
    }
    let d = motion.delta;
    let sens = MOUSE_SENS * settings.sensitivity;
    player.yaw -= d.x * sens;
    player.pitch = (player.pitch - d.y * sens).clamp(-1.45, 1.45);
    root_t.rotation = Quat::from_rotation_y(player.yaw);
    if let Ok(mut cam_t) = cam_q.single_mut() {
        cam_t.rotation = Quat::from_rotation_x(player.pitch);
    }
}

fn player_move(
    kb: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    keycard: Res<Keycard>,
    mut noise: ResMut<Noise>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    mut stride: Local<(f32, bool)>,
    mut root_q: Query<(&mut PlayerRoot, &mut Transform), Without<Camera3d>>,
    mut cam_q: Query<&mut Transform, (With<Camera3d>, Without<PlayerRoot>)>,
) {
    let Ok((mut player, mut root_t)) = root_q.single_mut() else {
        return;
    };
    let dt = time.delta_secs().min(MAX_STEP);

    // Shut in a locker: no walking, only the view through the slats.
    if player.hiding.is_some() {
        if let Ok(mut cam_t) = cam_q.single_mut() {
            cam_t.translation.y = SNEAK_EYE_HEIGHT;
        }
        return;
    }

    let mut wish = Vec2::ZERO;
    if kb.pressed(KeyCode::KeyW) {
        wish.y += 1.0;
    }
    if kb.pressed(KeyCode::KeyS) {
        wish.y -= 1.0;
    }
    if kb.pressed(KeyCode::KeyA) {
        wish.x -= 1.0;
    }
    if kb.pressed(KeyCode::KeyD) {
        wish.x += 1.0;
    }

    let moving = wish.length_squared() > 0.0;
    let sneaking = kb.pressed(KeyCode::ControlLeft) || kb.pressed(KeyCode::ControlRight);
    let sprint_requested =
        !sneaking && (kb.pressed(KeyCode::ShiftLeft) || kb.pressed(KeyCode::ShiftRight));
    let sprinting = update_stamina(&mut player, sprint_requested, moving, dt);
    let speed = if sneaking {
        SNEAK_SPEED
    } else if sprinting {
        SPRINT_SPEED
    } else {
        WALK_SPEED
    };

    let mut moved = false;
    if moving {
        wish = wish.normalize();
        let yaw = player.yaw;
        let fwd = Vec3::new(-yaw.sin(), 0.0, -yaw.cos());
        let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
        let step = (fwd * wish.y + right * wish.x) * speed * dt;

        let p = root_t.translation;
        if !player_blocked(p.x + step.x, p.z, keycard.0) {
            root_t.translation.x += step.x;
        }
        if !player_blocked(root_t.translation.x, p.z + step.z, keycard.0) {
            root_t.translation.z += step.z;
        }
        // Only bob when we actually moved, not while pushing against a wall.
        moved = root_t.translation != p;
        if moved {
            player.bob += speed * dt;
            stride.0 += (root_t.translation - p).length();
            if stride.0 >= audio::stride_length(sneaking, sprinting) {
                stride.0 = 0.0;
                stride.1 = !stride.1;
                audio::play_sfx_vol(
                    &mut commands,
                    &sounds.steps[stride.1 as usize],
                    audio::player_step_volume(sneaking, sprinting),
                );
            }
        }
    }

    let loudness = move_noise(moved, sprinting, sneaking);
    if loudness > 0.0 {
        noise.0.push((
            Vec2::new(root_t.translation.x, root_t.translation.z),
            loudness,
        ));
    }

    // subtle head-bob while moving; lower when sneaking
    if let Ok(mut cam_t) = cam_q.single_mut() {
        let lift = if moving {
            (player.bob * 7.5).sin() * 0.035
        } else {
            0.0
        };
        let eye = if sneaking { SNEAK_EYE_HEIGHT } else { EYE_HEIGHT };
        cam_t.translation.y = eye + lift;
    }
}

fn flashlight_flicker(time: Res<Time>, mut rng: ResMut<Rng>, mut flicker: ResMut<Flicker>) {
    flicker.next_in -= time.delta_secs();
    if flicker.next_in > 0.0 {
        return;
    }

    let roll = rng.roll();
    let (factor, hold) = if roll < 0.06 {
        (0.1, 0.04 + rng.roll() * 0.12) // brown-out dip
    } else if roll < 0.13 {
        (1.5, 0.03 + rng.roll() * 0.05) // overvoltage strobe
    } else {
        (1.0, 0.6 + rng.roll() * 2.5)
    };
    flicker.next_in = hold;
    flicker.factor = factor;
}

/// F toggles the beam, the battery drains while it shines, and the light's
/// intensity is the product of charge and flicker. The light is only written
/// when its value changes.
fn flashlight_update(
    kb: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    flicker: Res<Flicker>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    mut player_q: Query<&mut PlayerRoot>,
    mut light_q: Query<&mut SpotLight, With<Flashlight>>,
) {
    let (Ok(mut player), Ok(mut light)) = (player_q.single_mut(), light_q.single_mut()) else {
        return;
    };
    if kb.just_pressed(KeyCode::KeyF) && player.hiding.is_none() {
        player.light_on = !player.light_on;
        audio::play_sfx(&mut commands, &sounds.click);
    }
    if player.light_lit() {
        player.battery = drain_battery(player.battery, time.delta_secs().min(MAX_STEP));
    }
    let target = if player.light_lit() {
        FLASHLIGHT_LUMENS * flicker.factor * light_level(player.battery)
    } else {
        0.0
    };
    if light.intensity != target {
        light.intensity = target;
    }
}

// ----------------------------------------------------------------------- alien
fn alien_ai(
    time: Res<Time>,
    mut rng: ResMut<Rng>,
    mut noise: ResMut<Noise>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    player_q: Query<(&Transform, &PlayerRoot), Without<Alien>>,
    mut alien_q: Query<(&mut Alien, &mut Transform), Without<PlayerRoot>>,
    mut next: ResMut<NextState<GameState>>,
    mut stride: Local<(f32, bool)>,
) {
    let (Ok((p_t, player)), Ok((mut alien, mut a_t))) = (player_q.single(), alien_q.single_mut())
    else {
        noise.0.clear();
        return;
    };

    let hidden = player.hiding.is_some();
    let dist = p_t.translation.distance(a_t.translation);
    let los = !hidden && has_los(a_t.translation, p_t.translation);
    let sight = if player.light_lit() {
        ALIEN_SIGHT
    } else {
        ALIEN_SIGHT_DARK
    };
    let player_cell = map::world_to_cell(p_t.translation.x, p_t.translation.z);

    let dt = time.delta_secs().min(MAX_STEP);
    let start_pos = a_t.translation;
    let was_hunting = alien.mode == AlienMode::Hunt;
    track_player(&mut alien, sight, dist, los, dt);
    if hidden && alien.mode == AlienMode::Hunt {
        // It saw you go in, or lost you at a corner: it goes to look there.
        alien.investigate(player_cell);
    }
    if alien.mode != AlienMode::Hunt {
        let here = Vec2::new(a_t.translation.x, a_t.translation.z);
        for &(pos, radius) in &noise.0 {
            let cell = map::world_to_cell(pos.x, pos.y);
            if here.distance(pos) < radius && !map::is_wall(cell.0, cell.1) {
                alien.investigate(cell);
            }
        }
    }
    noise.0.clear();
    if was_hunting && alien.mode == AlienMode::Wander {
        let (ac, ar) = map::world_to_cell(a_t.translation.x, a_t.translation.z);
        alien.target = (ac, ar);
    }
    match alien.mode {
        AlienMode::Wander => {
            let (tx, tz) = map::cell_to_world(alien.target.0, alien.target.1);
            let to = Vec2::new(tx - a_t.translation.x, tz - a_t.translation.z);
            if to.length() < 0.3 {
                if hidden && alien.target == player_cell && rng.roll() < ALIEN_LOCKER_CHECK {
                    catch_player(&mut commands, &sounds, &mut next);
                }
                // pick a random open neighbour
                let (c, r) = alien.target;
                let mut options = [(0, 0); 4];
                let mut count = 0;
                for (dc, dr) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    if !map::is_wall(c + dc, r + dr) {
                        options[count] = (c + dc, r + dr);
                        count += 1;
                    }
                }
                if count > 0 {
                    alien.target = options[(rng.next() as usize) % count];
                }
            } else {
                let dir = to.normalize();
                if !move_actor(&mut a_t, dir, ALIEN_WANDER_SPEED, dt) {
                    // Wedged against a wall: re-aim from the current cell.
                    alien.target = map::world_to_cell(a_t.translation.x, a_t.translation.z);
                }
                let ahead = Vec3::new(a_t.translation.x + dir.x, 0.0, a_t.translation.z + dir.y);
                a_t.look_at(ahead, Vec3::Y);
            }
        }
        AlienMode::Investigate => {
            let alien_xz = Vec2::new(a_t.translation.x, a_t.translation.z);
            match alien.search {
                None => {
                    let goal = step_goal(alien_xz, alien.target);
                    let to = goal - alien_xz;
                    if to.length() > 0.05 {
                        let moved = move_actor(&mut a_t, to.normalize(), ALIEN_INVESTIGATE_SPEED, dt);
                        a_t.look_at(Vec3::new(goal.x, 0.0, goal.y), Vec3::Y);
                        if !moved {
                            // Wedged: give the noise up.
                            alien.mode = AlienMode::Wander;
                            alien.target = map::world_to_cell(alien_xz.x, alien_xz.y);
                        }
                    }
                    let (tx, tz) = map::cell_to_world(alien.target.0, alien.target.1);
                    let arrived = map::world_to_cell(alien_xz.x, alien_xz.y) == alien.target
                        && alien_xz.distance(Vec2::new(tx, tz)) < 0.4;
                    if arrived && alien.mode == AlienMode::Investigate {
                        if hidden
                            && alien.target == player_cell
                            && rng.roll() < ALIEN_LOCKER_CHECK
                        {
                            catch_player(&mut commands, &sounds, &mut next);
                        }
                        alien.search = Some(ALIEN_SEARCH_SECS);
                    }
                }
                Some(left) => {
                    // Stand and sweep the dark.
                    a_t.rotate_y(1.6 * dt);
                    if left <= dt {
                        alien.mode = AlienMode::Wander;
                        alien.target = map::world_to_cell(alien_xz.x, alien_xz.y);
                        alien.search = None;
                    } else {
                        alien.search = Some(left - dt);
                    }
                }
            }
        }
        AlienMode::Hunt => {
            let alien_xz = Vec2::new(a_t.translation.x, a_t.translation.z);
            let goal = hunt_goal(alien_xz, Vec2::new(p_t.translation.x, p_t.translation.z));
            let to = goal - alien_xz;
            if to.length() > 0.01 {
                move_actor(&mut a_t, to.normalize(), ALIEN_HUNT_SPEED, dt);
                a_t.look_at(Vec3::new(goal.x, 0.0, goal.y), Vec3::Y);
            }
            if dist < ALIEN_CATCH_DIST {
                catch_player(&mut commands, &sounds, &mut next);
            }
        }
    }

    // Footfalls: one per stride walked, quieter with distance from the player.
    stride.0 += (a_t.translation - start_pos).length();
    if stride.0 >= audio::stride_length(false, alien.mode == AlienMode::Hunt) {
        stride.0 = 0.0;
        stride.1 = !stride.1;
        audio::play_sfx_vol(
            &mut commands,
            &sounds.steps[stride.1 as usize],
            audio::distance_gain(dist),
        );
    }
}

fn catch_player(
    commands: &mut Commands,
    sounds: &SoundBank,
    next: &mut NextState<GameState>,
) {
    // Escaping wins over being caught on the same frame.
    if matches!(*next, NextState::Pending(GameState::Escaped)) {
        return;
    }
    audio::play_sfx(commands, &sounds.screech);
    next.set(GameState::Caught);
}

/// Where an investigating alien should head: the next cell on the shortest
/// path to `target`, or the middle of `target` once it is there.
fn step_goal(alien: Vec2, target: (i32, i32)) -> Vec2 {
    let here = map::world_to_cell(alien.x, alien.y);
    let step = map::next_step(here, target);
    let cell = if step == here { target } else { step };
    let (x, z) = map::cell_to_world(cell.0, cell.1);
    Vec2::new(x, z)
}

/// Where a hunting alien should head: the next cell on the shortest grid path,
/// or the player's exact position once they share a cell.
fn hunt_goal(alien: Vec2, player: Vec2) -> Vec2 {
    let (ac, ar) = map::world_to_cell(alien.x, alien.y);
    let (pc, pr) = map::world_to_cell(player.x, player.y);
    let step = map::next_step((ac, ar), (pc, pr));
    if step == (pc, pr) {
        player
    } else {
        let (gx, gz) = map::cell_to_world(step.0, step.1);
        Vec2::new(gx, gz)
    }
}

/// Moves with axis-separated wall sliding. Returns whether it moved at all.
fn move_actor(t: &mut Transform, dir: Vec2, speed: f32, dt: f32) -> bool {
    let step = dir * speed * dt;
    let before = t.translation;
    if !blocked(t.translation.x + step.x, t.translation.z) {
        t.translation.x += step.x;
    }
    if !blocked(t.translation.x, t.translation.z + step.y) {
        t.translation.z += step.y;
    }
    t.translation != before
}

// -------------------------------------------------------------------- pickups
fn rotate_pickups(time: Res<Time>, mut q: Query<&mut Transform, With<Pickup>>) {
    for mut t in &mut q {
        t.rotate_y(1.2 * time.delta_secs().min(MAX_STEP));
        t.translation.y = PICKUP_HEIGHT + (time.elapsed_secs() * 2.0 + t.translation.x).sin() * 0.1;
    }
}

#[allow(clippy::too_many_arguments)]
fn pickups(
    mut commands: Commands,
    mut player_q: Query<(&Transform, &mut PlayerRoot)>,
    items: Query<(Entity, &Transform, &Pickup), Without<PlayerRoot>>,
    doors: Query<Entity, With<Door>>,
    mut collected: ResMut<Collected>,
    mut keycard: ResMut<Keycard>,
    sounds: Res<SoundBank>,
) {
    let Ok((p_t, mut player)) = player_q.single_mut() else {
        return;
    };
    // Nothing to grab from inside a locker.
    if player.hiding.is_some() {
        return;
    }
    for (e, t, pickup) in &items {
        let d = Vec2::new(
            t.translation.x - p_t.translation.x,
            t.translation.z - p_t.translation.z,
        )
        .length();
        if d >= PICKUP_DIST {
            continue;
        }
        let sound = match pickup.0 {
            PickupKind::Cell => {
                collected.0 += 1;
                &sounds.chime
            }
            PickupKind::Battery => {
                player.battery = (player.battery + BATTERY_PICKUP).min(1.0);
                &sounds.chime
            }
            PickupKind::Can => {
                if player.cans >= CANS_MAX {
                    continue; // leave it for later
                }
                player.cans += 1;
                &sounds.click
            }
            PickupKind::Keycard => {
                keycard.0 = true;
                for door in &doors {
                    commands.entity(door).despawn();
                }
                &sounds.unlock
            }
        };
        commands.entity(e).despawn();
        audio::play_sfx(&mut commands, sound);
    }
}

/// E: climb into the nearest locker, or climb out. You cannot hide while the
/// alien is looking at you.
fn interact(
    kb: Res<ButtonInput<KeyCode>>,
    mut player_q: Query<(&mut Transform, &mut PlayerRoot), (Without<Alien>, Without<Locker>)>,
    lockers: Query<&Transform, (With<Locker>, Without<PlayerRoot>, Without<Alien>)>,
    alien_q: Query<&Transform, (With<Alien>, Without<PlayerRoot>, Without<Locker>)>,
) {
    if !kb.just_pressed(KeyCode::KeyE) {
        return;
    }
    let Ok((mut p_t, mut player)) = player_q.single_mut() else {
        return;
    };
    if let Some(exit) = player.hiding.take() {
        p_t.translation = exit;
        return;
    }
    let Some(locker) = nearest_locker(p_t.translation, lockers.iter().map(|t| t.translation))
    else {
        return;
    };
    if alien_q
        .single()
        .is_ok_and(|a| alien_watching(a.translation, p_t.translation))
    {
        return;
    }
    player.hiding = Some(p_t.translation);
    p_t.translation = Vec3::new(locker.x, 0.0, locker.z);
}

/// The closest locker within reach, measured on the floor plane.
fn nearest_locker(from: Vec3, lockers: impl Iterator<Item = Vec3>) -> Option<Vec3> {
    let flat = |v: Vec3| Vec2::new(v.x, v.z);
    lockers
        .filter(|l| flat(*l).distance(flat(from)) < HIDE_REACH)
        .min_by(|a, b| {
            flat(*a)
                .distance(flat(from))
                .total_cmp(&flat(*b).distance(flat(from)))
        })
}

/// Q: lob a can where you are looking.
fn throw_can(
    kb: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
    mesh_bank: Res<MeshBank>,
    mats: Res<MaterialBank>,
    mut player_q: Query<(&Transform, &mut PlayerRoot)>,
) {
    if !kb.just_pressed(KeyCode::KeyQ) {
        return;
    }
    let Ok((p_t, mut player)) = player_q.single_mut() else {
        return;
    };
    if player.cans == 0 || player.hiding.is_some() {
        return;
    }
    player.cans -= 1;
    // Aim a little above the crosshair; the can drops with gravity.
    let aim = Quat::from_rotation_y(player.yaw) * Quat::from_rotation_x(player.pitch + 0.12);
    let dir = aim * Vec3::NEG_Z;
    commands.spawn((
        Mesh3d(mesh_bank.unit_box.clone()),
        MeshMaterial3d(mats.can.clone()),
        Transform::from_translation(p_t.translation + Vec3::Y * (EYE_HEIGHT - 0.15) + dir * 0.5)
            .with_scale(Vec3::new(0.16, 0.24, 0.16)),
        Thrown {
            vel: dir * THROW_SPEED,
        },
        Round,
    ));
}

fn fly_cans(
    time: Res<Time>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    mut noise: ResMut<Noise>,
    mut cans: Query<(Entity, &mut Transform, &mut Thrown)>,
) {
    let dt = time.delta_secs().min(MAX_STEP);
    for (e, mut t, mut can) in &mut cans {
        let flight = fly(t.translation, can.vel, dt);
        t.translation = flight.pos;
        can.vel = flight.vel;
        t.rotate_x(9.0 * dt);
        if flight.landed {
            noise
                .0
                .push((Vec2::new(flight.pos.x, flight.pos.z), NOISE_THROW));
            audio::play_sfx(&mut commands, &sounds.clank);
            commands.entity(e).despawn();
        }
    }
}

fn tick_timer(time: Res<Time>, mut timer: ResMut<RunTimer>) {
    timer.0 += time.delta_secs();
}

fn pod_check(
    player_q: Query<&Transform, With<PlayerRoot>>,
    mut pod: Query<(&Transform, &mut PointLight), (With<PodLight>, Without<PlayerRoot>)>,
    collected: Res<Collected>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    mut next: ResMut<NextState<GameState>>,
) {
    let (Ok(p_t), Ok((pod_t, mut light))) = (player_q.single(), pod.single_mut()) else {
        return;
    };

    let powered = collected.0 >= CELLS_TO_WIN;
    let tint = if powered {
        Color::srgb(0.2, 1.0, 0.35)
    } else {
        Color::srgb(1.0, 0.15, 0.1)
    };
    // Only touch the light when the state actually changed: writing it every
    // frame re-extracts the light and marks it dirty for nothing.
    if light.color != tint {
        light.color = tint;
    }

    if powered && pod_distance(p_t.translation, pod_t.translation) < POD_RADIUS {
        audio::play_sfx(&mut commands, &sounds.win);
        next.set(GameState::Escaped);
    }
}

// -------------------------------------------------------------------- ambience
fn ambience(
    time: Res<Time>,
    mut pulse: ResMut<Pulse>,
    mut rng: ResMut<Rng>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    player_q: Query<&Transform, With<PlayerRoot>>,
    alien_q: Query<&Transform, (With<Alien>, Without<PlayerRoot>)>,
) {
    let (Ok(p_t), Ok(a_t)) = (player_q.single(), alien_q.single()) else {
        return;
    };
    let dist = p_t.translation.distance(a_t.translation);

    pulse.0.tick(time.delta());
    if pulse.0.just_finished() && dist < 12.0 {
        audio::play_sfx(&mut commands, &sounds.heartbeat);
        // closer = faster heartbeat
        let gap = 0.45 + (dist / 12.0).clamp(0.0, 1.0) * 1.3;
        pulse
            .0
            .set_duration(std::time::Duration::from_secs_f32(gap));
        pulse.0.reset();
    }

    // occasional skitter when it's near or watching you
    if dist < 14.0 && has_los(a_t.translation, p_t.translation) && rng.roll() < 0.004 {
        audio::play_sfx(&mut commands, &sounds.skitter);
    }
}

// ------------------------------------------------------------------------- HUD
/// `NAME [|||||.....]`, ten segments.
fn bar_label(name: &str, fraction: f32) -> String {
    let level = (fraction.clamp(0.0, 1.0) * 10.0).round() as usize;
    format!("{name} [{}{}]", "|".repeat(level), ".".repeat(10 - level))
}

fn stamina_label(stamina: f32) -> String {
    bar_label("STAMINA", stamina / STAMINA_MAX)
}

fn battery_label(battery: f32, on: bool) -> String {
    let bar = bar_label("LIGHT", battery);
    if battery <= 0.0 {
        format!("{bar} EMPTY")
    } else if on {
        bar
    } else {
        format!("{bar} OFF")
    }
}

fn items_label(cans: u32, keycard: bool) -> String {
    format!("CANS {cans} · KEYCARD {}", if keycard { "YES" } else { "NO" })
}

fn objective_text(cells: u32, keycard: bool) -> String {
    if !keycard {
        format!("Find the pink keycard for the security door · cells {cells}/{CELLS_TO_WIN}")
    } else if cells < CELLS_TO_WIN {
        format!("Collect the power cells · {cells}/{CELLS_TO_WIN}")
    } else {
        "Reach the escape pod".to_string()
    }
}

/// The context hint shown mid-screen, in priority order.
fn prompt_text(
    hiding: bool,
    near_locker: bool,
    watched: bool,
    near_locked_door: bool,
) -> &'static str {
    if hiding {
        "E  leave the locker"
    } else if near_locker && watched {
        "It is watching you. Too late to hide!"
    } else if near_locker {
        "E  hide"
    } else if near_locked_door {
        "SECURITY DOOR · keycard required"
    } else {
        ""
    }
}

/// Consume stamina while sprinting. Exhaustion locks sprint until stamina has
/// recovered to `SPRINT_RESUME_FRACTION`, so tapping Shift at zero cannot
/// restart it.
fn update_stamina(player: &mut PlayerRoot, sprint_requested: bool, moving: bool, dt: f32) -> bool {
    let sprinting = sprint_requested && moving && !player.sprint_exhausted && player.stamina > 0.0;
    if sprinting {
        player.stamina = (player.stamina - STAMINA_DRAIN_PER_SEC * dt).max(0.0);
        if player.stamina == 0.0 {
            player.sprint_exhausted = true;
        }
    } else {
        player.stamina = (player.stamina + STAMINA_RECOVER_PER_SEC * dt).min(STAMINA_MAX);
        if player.stamina >= STAMINA_MAX * SPRINT_RESUME_FRACTION {
            player.sprint_exhausted = false;
        }
    }
    sprinting
}

#[allow(clippy::too_many_arguments)]
fn hud_update(
    collected: Res<Collected>,
    keycard: Res<Keycard>,
    timer: Res<RunTimer>,
    player_q: Query<&PlayerRoot>,
    mut cells_q: Query<&mut Text, With<HudCells>>,
    mut stamina_q: Query<(&mut Text, &mut HudStamina), Without<HudCells>>,
    mut battery_q: Query<(&mut Text, &mut HudBattery), (Without<HudCells>, Without<HudStamina>)>,
    mut items_q: Query<
        (&mut Text, &mut HudItems),
        (Without<HudCells>, Without<HudStamina>, Without<HudBattery>),
    >,
    mut time_q: Query<
        (&mut Text, &mut HudTime),
        (
            Without<HudCells>,
            Without<HudStamina>,
            Without<HudBattery>,
            Without<HudItems>,
        ),
    >,
    mut objective_q: Query<
        &mut Text,
        (
            With<HudObjective>,
            Without<HudCells>,
            Without<HudStamina>,
            Without<HudBattery>,
            Without<HudItems>,
            Without<HudTime>,
        ),
    >,
    mut overlay_q: Query<&mut Visibility, With<HiddenOverlay>>,
) {
    if collected.is_changed() {
        for mut text in &mut cells_q {
            text.0 = format!("CELLS {}/{}", collected.0, CELLS_TO_WIN);
        }
    }
    if collected.is_changed() || keycard.is_changed() {
        for mut text in &mut objective_q {
            text.0 = objective_text(collected.0, keycard.0);
        }
    }

    // Seconds only: rebuilding the string every frame would be pointless.
    let secs = timer.0 as u32;
    for (mut text, mut hud) in &mut time_q {
        if hud.displayed_secs != secs {
            text.0 = format!("TIME {}", save::format_time(secs as f32));
            hud.displayed_secs = secs;
        }
    }

    let Ok(player) = player_q.single() else {
        return;
    };
    let level = ((player.stamina / STAMINA_MAX).clamp(0.0, 1.0) * 10.0).round() as u8;
    for (mut text, mut hud) in &mut stamina_q {
        if hud.displayed_level != level {
            text.0 = stamina_label(player.stamina);
            hud.displayed_level = level;
        }
    }
    let shown = ((player.battery * 10.0).round() as u8, player.light_on);
    for (mut text, mut hud) in &mut battery_q {
        if hud.displayed != shown {
            text.0 = battery_label(player.battery, player.light_on);
            hud.displayed = shown;
        }
    }
    let items = (player.cans, keycard.0);
    for (mut text, mut hud) in &mut items_q {
        if hud.displayed != items {
            text.0 = items_label(player.cans, keycard.0);
            hud.displayed = items;
        }
    }
    let overlay = if player.hiding.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut vis in &mut overlay_q {
        if *vis != overlay {
            *vis = overlay;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prompt_update(
    keycard: Res<Keycard>,
    player_q: Query<(&Transform, &PlayerRoot), (Without<Alien>, Without<Locker>, Without<Door>)>,
    lockers: Query<&Transform, (With<Locker>, Without<PlayerRoot>, Without<Alien>)>,
    doors: Query<&Transform, (With<Door>, Without<PlayerRoot>, Without<Alien>)>,
    alien_q: Query<&Transform, (With<Alien>, Without<PlayerRoot>, Without<Locker>, Without<Door>)>,
    mut prompt_q: Query<&mut Text, With<HudPrompt>>,
) {
    let (Ok((p_t, player)), Ok(mut text)) = (player_q.single(), prompt_q.single_mut()) else {
        return;
    };
    let pos = p_t.translation;
    let near_locker = nearest_locker(pos, lockers.iter().map(|t| t.translation)).is_some();
    let watched = alien_q
        .single()
        .is_ok_and(|a| alien_watching(a.translation, pos));
    let near_door = !keycard.0
        && doors.iter().any(|d| {
            Vec2::new(d.translation.x - pos.x, d.translation.z - pos.z).length() < DOOR_PROMPT_DIST
        });
    let wanted = prompt_text(player.hiding.is_some(), near_locker, watched, near_door);
    if text.0 != wanted {
        text.0 = wanted.to_string();
    }
}

// ------------------------------------------------------------------ end screens
fn end_screen(commands: &mut Commands, lines: &[&str], color: Color, tint: Color) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                row_gap: Val::Px(14.0),
                ..default()
            },
            BackgroundColor(tint),
            Message,
        ))
        .with_children(|parent| {
            for (i, line) in lines.iter().enumerate() {
                parent.spawn((
                    Text::new(*line),
                    TextFont {
                        font_size: FontSize::Px(if i == 0 { 52.0 } else { 20.0 }),
                        ..default()
                    },
                    TextColor(if i == 0 {
                        color
                    } else {
                        Color::srgb(0.75, 0.75, 0.8)
                    }),
                ));
            }
        });
}

fn show_caught(mut commands: Commands, timer: Res<RunTimer>) {
    let survived = format!("You lasted {}", save::format_time(timer.0));
    end_screen(
        &mut commands,
        &[
            "IT FOUND YOU",
            survived.as_str(),
            "The ship goes quiet. — ENTER to try again",
        ],
        Color::srgb(1.0, 0.25, 0.2),
        Color::srgba(0.28, 0.0, 0.0, 0.55),
    );
}

fn show_escaped(mut commands: Commands, timer: Res<RunTimer>, mut best: ResMut<BestTime>) {
    let new_best = save::is_new_best(best.0, timer.0);
    if new_best {
        best.0 = Some(timer.0);
        save::store(timer.0);
    }
    let time = if new_best {
        format!("TIME {} · NEW BEST", save::format_time(timer.0))
    } else {
        format!(
            "TIME {} · best {}",
            save::format_time(timer.0),
            best.0.map_or_else(String::new, save::format_time)
        )
    };
    end_screen(
        &mut commands,
        &[
            "YOU ESCAPED",
            time.as_str(),
            "The pod detaches into the black. — ENTER to play again",
        ],
        Color::srgb(0.35, 1.0, 0.5),
        Color::srgba(0.0, 0.2, 0.08, 0.5),
    );
}

fn show_menu(mut commands: Commands, best: Res<BestTime>) {
    let record = best.0.map_or_else(
        || "No escape on record yet".to_string(),
        |b| format!("Best escape {}", save::format_time(b)),
    );
    end_screen(
        &mut commands,
        &[
            "DERELICT",
            "Power the escape pod. Do not be caught.",
            record.as_str(),
            "WASD move · SHIFT sprint · CTRL sneak · F flashlight",
            "Q throw a can to lure it · E hide in lockers · ESC pause",
            "ENTER or click to begin · O settings",
        ],
        Color::srgb(0.85, 0.2, 0.18),
        Color::srgba(0.0, 0.0, 0.0, 0.78),
    );
}

/// ENTER or a click starts the game from the title screen.
fn start_from_menu(
    kb: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut next: ResMut<NextState<GameState>>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    if kb.just_pressed(KeyCode::Enter) || mouse.just_pressed(MouseButton::Left) {
        next.set(GameState::Playing);
        set_cursor_grabbed(&mut cursors, true);
    }
}

fn show_paused(mut commands: Commands) {
    end_screen(
        &mut commands,
        &["PAUSED", "ESC or click to resume · O settings"],
        Color::srgb(0.8, 0.85, 0.9),
        Color::srgba(0.0, 0.0, 0.0, 0.6),
    );
}

fn clear_messages(mut commands: Commands, messages: Query<Entity, With<Message>>) {
    for e in &messages {
        commands.entity(e).despawn();
    }
}

// Bevy injects system params, so this is an argument list only in appearance.
#[allow(clippy::too_many_arguments)]
fn restart_game(
    mut commands: Commands,
    kb: Res<ButtonInput<KeyCode>>,
    round: Query<Entity, Or<(With<Round>, With<Message>)>>,
    mesh_bank: Res<MeshBank>,
    mut meshes: ResMut<Assets<Mesh>>,
    mats: Res<MaterialBank>,
    quality: Res<Quality>,
    mut collected: ResMut<Collected>,
    mut keycard: ResMut<Keycard>,
    mut timer: ResMut<RunTimer>,
    mut noise: ResMut<Noise>,
    mut next: ResMut<NextState<GameState>>,
) {
    if !kb.just_pressed(KeyCode::Enter) {
        return;
    }
    for e in &round {
        commands.entity(e).despawn();
    }
    collected.0 = 0;
    keycard.0 = false;
    timer.0 = 0.0;
    noise.0.clear();
    // A new round plays on a new ship: swap the wall mesh and the props.
    map::select_next(false);
    meshes
        .insert(&mesh_bank.walls, assets::wall_mesh())
        .expect("the wall mesh handle is strong, so its asset slot exists");
    build_layout_props(&mut commands, &mesh_bank, &mats);
    spawn_player(&mut commands, &quality);
    spawn_alien(&mut commands, &mesh_bank, &mats);
    spawn_pickups(&mut commands, &mesh_bank, &mats);
    spawn_door(&mut commands, &mesh_bank, &mats);
    next.set(GameState::Playing);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_pauses_resumes_and_frees_the_cursor_on_end_screens() {
        assert_eq!(escape_action(&GameState::Playing), EscapeAction::Pause);
        assert_eq!(escape_action(&GameState::Paused), EscapeAction::Resume);
        assert_eq!(
            escape_action(&GameState::Caught),
            EscapeAction::ReleaseCursor
        );
        assert_eq!(
            escape_action(&GameState::Escaped),
            EscapeAction::ReleaseCursor
        );
    }

    #[test]
    fn move_actor_reports_when_wedged_against_a_wall() {
        // Find an open cell with a wall to its east, stand at its centre and push east.
        let (c, r) = (1..40)
            .flat_map(|c| (1..40).map(move |r| (c, r)))
            .find(|&(c, r)| !map::is_wall(c, r) && map::is_wall(c + 1, r))
            .expect("map has an open cell next to a wall");
        let (x, z) = map::cell_to_world(c, r);
        let mut t = Transform::from_xyz(x, 0.0, z);
        // Large step: the east move is rejected and there is no z motion.
        assert!(!move_actor(&mut t, Vec2::X, 1.0, 10.0));
        // Pushing the other way into open space does move.
        let open_west = !map::is_wall(c - 1, r);
        if open_west {
            assert!(move_actor(&mut t, -Vec2::X, 1.0, 0.1));
        }
    }

    fn test_player() -> PlayerRoot {
        PlayerRoot::new()
    }

    #[test]
    fn sprinting_drains_stamina_and_walking_recovers_it() {
        let mut player = test_player();

        assert!(update_stamina(&mut player, true, true, 2.0));
        assert_eq!(player.stamina, STAMINA_MAX - 2.0);

        assert!(!update_stamina(&mut player, false, true, 1.0));
        assert_eq!(player.stamina, STAMINA_MAX - 0.5);

        assert!(!update_stamina(&mut player, false, false, 10.0));
        assert_eq!(
            player.stamina, STAMINA_MAX,
            "recovery is capped at max stamina"
        );
    }

    #[test]
    fn exhaustion_locks_sprint_until_stamina_recovers_to_threshold() {
        let mut player = test_player();
        player.stamina = 0.1;

        assert!(update_stamina(&mut player, true, true, 0.1));
        assert_eq!(player.stamina, 0.0);
        assert!(player.sprint_exhausted);

        // Tapping Shift (releasing, then pressing again) must not unlock sprint.
        assert!(!update_stamina(&mut player, false, true, 0.1));
        assert!(player.sprint_exhausted, "release alone does not unlock");
        assert!(!update_stamina(&mut player, true, true, 0.1));
        assert!(player.sprint_exhausted);

        // Recover past 20% of max (1.0 of 5.0) and sprint is available again.
        assert!(!update_stamina(&mut player, false, true, 1.0));
        assert!(player.stamina >= STAMINA_MAX * SPRINT_RESUME_FRACTION);
        assert!(!player.sprint_exhausted);
        assert!(update_stamina(&mut player, true, true, 0.0));
    }

    #[test]
    fn stamina_does_not_drain_when_sprint_is_held_while_stationary() {
        let mut player = test_player();
        player.stamina = 2.0;

        assert!(!update_stamina(&mut player, true, false, 1.0));
        assert_eq!(player.stamina, 2.0 + STAMINA_RECOVER_PER_SEC);
    }

    #[test]
    fn stamina_hud_rounds_to_ten_readable_segments() {
        assert_eq!(stamina_label(STAMINA_MAX), "STAMINA [||||||||||]");
        assert_eq!(stamina_label(STAMINA_MAX / 2.0), "STAMINA [|||||.....]");
        assert_eq!(stamina_label(0.0), "STAMINA [..........]");
    }

    #[test]
    fn menu_start_state_frees_the_cursor_on_escape() {
        assert_eq!(GameState::default(), GameState::Menu);
        assert_eq!(escape_action(&GameState::Menu), EscapeAction::ReleaseCursor);
    }

    #[test]
    fn battery_drains_only_to_zero_and_dims_when_low() {
        assert_eq!(drain_battery(1.0, BATTERY_SECS / 2.0), 0.5);
        assert_eq!(drain_battery(0.01, BATTERY_SECS), 0.0, "never negative");
        assert_eq!(light_level(1.0), 1.0);
        assert_eq!(light_level(BATTERY_DIM_BELOW), 1.0);
        assert!(light_level(BATTERY_DIM_BELOW / 2.0) < 1.0);
        assert!(light_level(0.001) > 0.0 && light_level(0.001) < 0.3);
        assert_eq!(light_level(0.0), 0.0, "an empty battery is dark");
    }

    #[test]
    fn the_light_only_shines_when_on_charged_and_not_hiding() {
        let mut p = test_player();
        assert!(p.light_lit());
        p.light_on = false;
        assert!(!p.light_lit());
        p.light_on = true;
        p.battery = 0.0;
        assert!(!p.light_lit());
        p.battery = 0.5;
        p.hiding = Some(Vec3::ZERO);
        assert!(!p.light_lit());
    }

    #[test]
    fn sneaking_is_silent_and_sprinting_is_loudest() {
        assert_eq!(move_noise(false, true, false), 0.0, "standing still");
        assert_eq!(move_noise(true, false, true), 0.0, "sneaking");
        assert_eq!(move_noise(true, false, false), NOISE_WALK);
        assert_eq!(move_noise(true, true, false), NOISE_SPRINT);
        assert!(NOISE_SPRINT > NOISE_WALK && NOISE_THROW > NOISE_SPRINT);
    }

    #[test]
    fn a_thrown_can_arcs_and_lands_on_the_floor() {
        let start = Vec3::new(0.0, 1.4, 0.0);
        let (mut pos, mut vel) = (start, Vec3::new(0.0, 0.0, -THROW_SPEED));
        // The start cell has open floor around it only at a spawn, so fly in a
        // spot with no walls by stopping at the first landing.
        for _ in 0..400 {
            let f = fly(pos, vel, 1.0 / 60.0);
            pos = f.pos;
            vel = f.vel;
            if f.landed {
                assert!(pos.y <= 1.4, "the can never rises above where it was thrown");
                return;
            }
        }
        panic!("the can never landed");
    }

    #[test]
    fn a_can_stops_at_a_wall_instead_of_passing_through() {
        let (c, r) = (1..40)
            .flat_map(|c| (1..40).map(move |r| (c, r)))
            .find(|&(c, r)| !map::is_wall(c, r) && map::is_wall(c + 1, r))
            .expect("an open cell beside a wall");
        let (x, z) = map::cell_to_world(c, r);
        let start = Vec3::new(x + map::SIZE * 0.45, 1.5, z);
        let f = fly(start, Vec3::new(30.0, 0.0, 0.0), 0.05);
        assert!(f.landed, "hit the wall");
        assert_eq!(f.pos, start, "stopped before entering it");
    }

    #[test]
    fn the_locked_door_blocks_the_player_but_never_the_alien() {
        let (c, r) = map::find_all('D')[0];
        let (x, z) = map::cell_to_world(c, r);
        assert!(player_blocked(x, z, false), "locked door is solid");
        assert!(!player_blocked(x, z, true), "keycard opens it");
        assert!(!blocked(x, z), "the alien walks through");
        let (ax, az) = map::cell_to_world(map::find_all('A')[0].0, map::find_all('A')[0].1);
        assert!(!player_blocked(ax, az, false));
    }

    #[test]
    fn lockers_are_chosen_by_floor_distance_within_reach() {
        let near = Vec3::new(1.0, 1.0, 0.0);
        let nearer = Vec3::new(0.5, 0.0, 0.0);
        let far = Vec3::new(HIDE_REACH + 1.0, 0.0, 0.0);
        assert_eq!(
            nearest_locker(Vec3::ZERO, [near, nearer, far].into_iter()),
            Some(nearer)
        );
        assert_eq!(nearest_locker(Vec3::ZERO, [far].into_iter()), None);
    }

    #[test]
    fn it_investigates_a_noise_then_the_sight_of_you_turns_it_into_a_hunt() {
        let mut a = Alien::new(AlienMode::Wander, (1, 1));
        a.investigate((4, 4));
        assert_eq!(a.mode, AlienMode::Investigate);
        assert_eq!(a.target, (4, 4));
        track_player(&mut a, ALIEN_SIGHT, 5.0, false, 0.016);
        assert_eq!(a.mode, AlienMode::Investigate, "heard, not seen");
        track_player(&mut a, ALIEN_SIGHT, 5.0, true, 0.016);
        assert_eq!(a.mode, AlienMode::Hunt);
        assert_eq!(a.search, None);
    }

    #[test]
    fn darkness_shortens_how_far_it_notices_you() {
        let mut a = Alien::new(AlienMode::Wander, (0, 0));
        track_player(&mut a, ALIEN_SIGHT_DARK, ALIEN_SIGHT_DARK + 1.0, true, 0.016);
        assert_eq!(a.mode, AlienMode::Wander, "unseen in the dark");
        track_player(&mut a, ALIEN_SIGHT, ALIEN_SIGHT_DARK + 1.0, true, 0.016);
        assert_eq!(a.mode, AlienMode::Hunt, "the same spot is visible with the light");
    }

    #[test]
    fn step_goal_walks_the_path_then_centres_on_the_target() {
        let from = map::find_all('A')[0];
        let target = map::find_all('S')[0];
        let (fx, fz) = map::cell_to_world(from.0, from.1);
        let goal = step_goal(Vec2::new(fx, fz), target);
        let goal_cell = map::world_to_cell(goal.x, goal.y);
        assert_eq!(goal_cell, map::next_step(from, target));
        let (tx, tz) = map::cell_to_world(target.0, target.1);
        assert_eq!(step_goal(Vec2::new(tx, tz), target), Vec2::new(tx, tz));
    }

    #[test]
    fn the_objective_follows_progress() {
        assert!(objective_text(0, false).contains("keycard"));
        assert!(objective_text(2, true).contains("power cells"));
        assert_eq!(objective_text(CELLS_TO_WIN, true), "Reach the escape pod");
    }

    #[test]
    fn prompts_prefer_the_locker_over_the_door() {
        assert_eq!(prompt_text(true, true, false, false), "E  leave the locker");
        assert_eq!(prompt_text(false, true, false, true), "E  hide");
        assert!(prompt_text(false, true, true, false).contains("watching"));
        assert!(prompt_text(false, false, false, true).contains("keycard"));
        assert_eq!(prompt_text(false, false, false, false), "");
    }

    #[test]
    fn hud_labels_show_light_state() {
        assert_eq!(battery_label(1.0, true), "LIGHT [||||||||||]");
        assert_eq!(battery_label(0.5, false), "LIGHT [|||||.....] OFF");
        assert_eq!(battery_label(0.0, true), "LIGHT [..........] EMPTY");
        assert_eq!(items_label(2, true), "CANS 2 · KEYCARD YES");
    }

    #[test]
    fn pickup_tiles_map_to_kinds() {
        assert_eq!(PickupKind::from_tile('C'), Some(PickupKind::Cell));
        assert_eq!(PickupKind::from_tile('B'), Some(PickupKind::Battery));
        assert_eq!(PickupKind::from_tile('T'), Some(PickupKind::Can));
        assert_eq!(PickupKind::from_tile('K'), Some(PickupKind::Keycard));
        assert_eq!(PickupKind::from_tile('.'), None);
        for tile in ['B', 'T', 'K', 'C'] {
            assert!(!map::find_all(tile).is_empty(), "no '{tile}' on the map");
        }
    }

    #[test]
    fn the_map_has_exactly_the_cells_needed_to_win() {
        assert_eq!(
            map::find_all('C').len(),
            CELLS_TO_WIN as usize,
            "the win condition and the number of power cells disagree"
        );
    }

    #[test]
    fn the_pod_can_actually_be_reached() {
        // Regression: the beacon light hovers 2.2 m above the floor, and a 3D
        // distance to it could never be smaller than POD_RADIUS, so the pod
        // could not be won. Distance is horizontal.
        let pod = Vec3::new(0.0, 2.2, 0.0);
        assert!(pod_distance(Vec3::ZERO, pod) < POD_RADIUS);
        assert!(pod_distance(Vec3::new(POD_RADIUS * 0.8, 0.0, 0.0), pod) < POD_RADIUS);
        assert!(pod_distance(Vec3::new(POD_RADIUS * 1.5, 0.0, 0.0), pod) > POD_RADIUS);
    }

    #[test]
    fn player_start_is_not_inside_a_wall() {
        let (c, r) = map::find_all('S')[0];
        let (x, z) = map::cell_to_world(c, r);
        assert!(!blocked(x, z), "the player spawns inside geometry");
    }

    #[test]
    fn alien_start_is_not_inside_a_wall() {
        let (c, r) = map::find_all('A')[0];
        let (x, z) = map::cell_to_world(c, r);
        assert!(!blocked(x, z), "the alien spawns inside geometry");
    }

    #[test]
    fn hunt_gives_up_when_it_loses_the_player() {
        let mut a = Alien::new(AlienMode::Hunt, (0, 0));
        track_player(&mut a, ALIEN_SIGHT, 5.0, false, ALIEN_LOSE_TRACK_SECS + 0.1);
        assert_eq!(a.mode, AlienMode::Wander);
    }

    #[test]
    fn hunt_starts_only_with_sight() {
        let mut a = Alien::new(AlienMode::Wander, (0, 0));
        track_player(&mut a, ALIEN_SIGHT, 5.0, false, 0.016);
        assert_eq!(a.mode, AlienMode::Wander, "heard, not seen");
        track_player(&mut a, ALIEN_SIGHT, ALIEN_SIGHT + 1.0, true, 0.016);
        assert_eq!(a.mode, AlienMode::Wander, "too far away");
        track_player(&mut a, ALIEN_SIGHT, ALIEN_SIGHT - 1.0, true, 0.016);
        assert_eq!(a.mode, AlienMode::Hunt);
    }

    // Drive a hunting alien from every open cell toward a stationary player,
    // using the real steering and movement code, and require it to arrive.
    #[test]
    fn hunting_alien_reaches_fixed_player_positions_from_every_cell() {
        let open: Vec<(i32, i32)> = (0..map::H)
            .flat_map(|r| (0..map::W).map(move |c| (c, r)))
            .filter(|&(c, r)| !map::is_wall(c, r))
            .collect();
        let players = [
            map::find_all('S')[0],
            map::find_all('E')[0],
            map::find_all('C')[0],
        ];
        let mut stuck = Vec::new();
        for &a in &open {
            for &p in &players {
                if a == p {
                    continue;
                }
                let (ax, az) = map::cell_to_world(a.0, a.1);
                let (px, pz) = map::cell_to_world(p.0, p.1);
                let player = Vec2::new(px, pz);
                let mut t = Transform::from_xyz(ax, 0.0, az);
                let mut arrived = false;
                for _ in 0..3600 {
                    let pos = Vec2::new(t.translation.x, t.translation.z);
                    if pos.distance(player) < ALIEN_CATCH_DIST {
                        arrived = true;
                        break;
                    }
                    let to = hunt_goal(pos, player) - pos;
                    if to.length() > 0.01 {
                        move_actor(&mut t, to.normalize(), ALIEN_HUNT_SPEED, 1.0 / 60.0);
                    }
                }
                if !arrived {
                    stuck.push((a, p));
                }
            }
        }
        assert!(
            stuck.is_empty(),
            "{} hunts stalled, e.g. {:?}",
            stuck.len(),
            &stuck[..stuck.len().min(5)]
        );
    }

    #[test]
    fn hunt_persists_for_ten_seconds_without_sight() {
        let mut a = Alien::new(AlienMode::Hunt, (0, 0));
        let dt = 1.0 / 60.0;
        let frames = (ALIEN_LOSE_TRACK_SECS / dt) as usize;
        for _ in 0..frames - 60 {
            track_player(&mut a, ALIEN_SIGHT, 5.0, false, dt);
        }
        assert_eq!(a.mode, AlienMode::Hunt, "gave up before 10 s");
        track_player(&mut a, ALIEN_SIGHT, 5.0, true, dt);
        assert_eq!(a.lost_for, 0.0, "regaining sight resets the timer");
        for _ in 0..frames + 60 {
            track_player(&mut a, ALIEN_SIGHT, 5.0, false, dt);
        }
        assert_eq!(a.mode, AlienMode::Wander, "still hunting after 10 s");
    }

    #[test]
    fn alien_can_walk_to_the_player() {
        let mut cur = map::find_all('A')[0];
        let target = map::find_all('S')[0];
        for _ in 0..200 {
            if cur == target {
                return;
            }
            let next = map::next_step(cur, target);
            let d = (next.0 - cur.0).abs() + (next.1 - cur.1).abs();
            assert!(
                d <= 1 && !map::is_wall(next.0, next.1),
                "bad step {cur:?} -> {next:?}"
            );
            cur = next;
        }
        panic!("alien never reached spawn; stopped at {cur:?}");
    }
}
