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

mod assets;
mod audio;
mod map;
mod perf;
mod quality;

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

const CELL_PICKUP_DIST: f32 = 1.4;
const CELLS_TO_WIN: u32 = 3;
const POD_RADIUS: f32 = 2.2;

const ALIEN_SIGHT: f32 = 14.0;
const ALIEN_WANDER_SPEED: f32 = 1.4;
const ALIEN_HUNT_SPEED: f32 = 3.4;
const ALIEN_CATCH_DIST: f32 = 1.1;
const ALIEN_GIVE_UP: f32 = 18.0;
const ALIEN_LOSE_TRACK_SECS: f32 = 10.0;

/// Longest simulation step. After a hitch the world slows down instead of
/// letting an actor move farther than a wall is thick in a single frame.
const MAX_STEP: f32 = 0.05;

const FLASHLIGHT_LUMENS: f32 = 420_000.0;

/// True when the player's collision square overlaps a wall.
fn blocked(x: f32, z: f32) -> bool {
    for dx in [-PLAYER_RADIUS, 0.0, PLAYER_RADIUS] {
        for dz in [-PLAYER_RADIUS, 0.0, PLAYER_RADIUS] {
            if map::is_wall_at_world(x + dx, z + dz) {
                return true;
            }
        }
    }
    false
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
    #[default]
    Playing,
    /// Esc pressed: the world is frozen and the cursor is free.
    Paused,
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
        GameState::Caught | GameState::Escaped => EscapeAction::ReleaseCursor,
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
}

#[derive(Component)]
struct HeadCam;

#[derive(Component)]
struct Flashlight;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlienMode {
    Wander,
    Hunt,
}

#[derive(Component)]
struct Alien {
    mode: AlienMode,
    target: (i32, i32),
    // seconds since the alien last had line of sight on the player while hunting
    lost_for: f32,
}

/// Hunt/wander switching. A hunt keeps pursuing along the grid path for
/// ALIEN_LOSE_TRACK_SECS after losing sight, then gives up.
fn track_player(alien: &mut Alien, dist: f32, los: bool, dt: f32) {
    match alien.mode {
        AlienMode::Wander => {
            if dist < ALIEN_SIGHT && los {
                alien.mode = AlienMode::Hunt;
                alien.lost_for = 0.0;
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

#[derive(Component)]
struct CellPickup;

#[derive(Component)]
struct PodLight;

#[derive(Component)]
struct HudCells;

#[derive(Component)]
struct HudStamina {
    displayed_level: u8,
}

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

#[derive(Resource)]
struct Pulse(Timer);

/// The flashlight's brown-out/strobe state. It is deliberately time driven:
/// rolling random numbers every frame turned the light into a 60 Hz strobe and
/// marked the light as changed (re-extracted, re-uploaded) on every frame.
#[derive(Resource)]
struct Flicker {
    next_in: f32,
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
        .insert_resource(Flicker { next_in: 3.0 })
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "DERELICT".into(),
                resolution: quality.window_size().into(),
                ..default()
            }),
            ..default()
        }))
        .add_plugins(perf::PerfPlugin)
        .init_state::<GameState>()
        .init_resource::<Collected>()
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (
                player_look,
                player_move,
                flashlight_flicker,
                // pod_check runs first so alien_ai can see a pending escape.
                alien_ai.after(pod_check),
                rotate_cells,
                pickups,
                pod_check,
                ambience,
                hud_update,
            )
                .run_if(in_state(GameState::Playing)),
        )
        .add_systems(
            Update,
            (grab_cursor_on_click, handle_escape, resume_on_click),
        )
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

    let (mesh_bank, mats) = assets::build(&mut images, &mut meshes, &mut materials);
    let sounds = SoundBank::load(&mut audio_assets);

    // --- static environment (never respawned) -------------------------------
    build_environment(&mut commands, &mesh_bank, &mats);

    // --- round entities -----------------------------------------------------
    spawn_player(&mut commands, &quality);
    spawn_alien(&mut commands, &mesh_bank, &mats);
    spawn_cells(&mut commands, &mesh_bank, &mats);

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
            ));
        }
        commands.spawn((
            Mesh3d(mesh_bank.unit_box.clone()),
            MeshMaterial3d(mats.pod.clone()),
            Transform::from_xyz(x, 2.9, z).with_scale(Vec3::new(2.5, 0.3, 0.5)),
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
        ));
    }
}

fn spawn_player(commands: &mut Commands, quality: &Quality) {
    let (c, r) = map::find_all('S').first().copied().unwrap_or((1, 1));
    let (x, z) = map::cell_to_world(c, r);

    commands
        .spawn((
            PlayerRoot {
                yaw: 0.0,
                pitch: 0.0,
                bob: 0.0,
                stamina: STAMINA_MAX,
                sprint_exhausted: false,
            },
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
            Alien {
                mode: AlienMode::Wander,
                target: (c, r),
                lost_for: 0.0,
            },
            Transform::from_xyz(x, 0.0, z),
            Visibility::default(),
            Round,
        ))
        .with_children(|root| {
            // torso
            root.spawn((
                Mesh3d(mesh_bank.unit_box.clone()),
                MeshMaterial3d(mats.alien_skin.clone()),
                Transform::from_xyz(0.0, 1.05, 0.0).with_scale(Vec3::new(0.7, 1.7, 0.45)),
            ));
            // head
            root.spawn((
                Mesh3d(mesh_bank.unit_box.clone()),
                MeshMaterial3d(mats.alien_skin.clone()),
                Transform::from_xyz(0.0, 2.05, 0.05).with_scale(Vec3::new(0.45, 0.42, 0.35)),
            ));
            // eyes
            for off in [-0.12, 0.12] {
                root.spawn((
                    Mesh3d(mesh_bank.sphere.clone()),
                    MeshMaterial3d(mats.alien_eye.clone()),
                    Transform::from_xyz(off, 2.1, 0.24).with_scale(Vec3::splat(0.09)),
                ));
            }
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

fn spawn_cells(commands: &mut Commands, mesh_bank: &MeshBank, mats: &MaterialBank) {
    for (c, r) in map::find_all('C') {
        let (x, z) = map::cell_to_world(c, r);
        commands
            .spawn((
                Mesh3d(mesh_bank.unit_box.clone()),
                MeshMaterial3d(mats.cell.clone()),
                Transform::from_xyz(x, 0.9, z).with_scale(Vec3::splat(0.28)),
                CellPickup,
                Round,
            ))
            .with_children(|p| {
                p.spawn((
                    PointLight {
                        color: Color::srgb(0.3, 1.0, 1.0),
                        intensity: 7_000.0,
                        range: 7.0,
                        ..default()
                    },
                    Transform::from_xyz(0.0, 2.5, 0.0),
                ));
            });
    }
}

fn spawn_hud(commands: &mut Commands) {
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(16.0),
            top: Val::Px(14.0),
            ..default()
        },
        Text::new(format!("CELLS 0/{CELLS_TO_WIN}")),
        TextFont {
            font_size: FontSize::Px(22.0),
            ..default()
        },
        TextColor(Color::srgb(0.7, 0.85, 0.9)),
        HudCells,
    ));
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(16.0),
            top: Val::Px(44.0),
            ..default()
        },
        Text::new(stamina_label(STAMINA_MAX)),
        TextFont {
            font_size: FontSize::Px(16.0),
            ..default()
        },
        TextColor(Color::srgb(0.65, 0.85, 0.75)),
        HudStamina {
            displayed_level: 10,
        },
    ));
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(16.0),
            bottom: Val::Px(14.0),
            ..default()
        },
        Text::new(format!(
            "WASD move · SHIFT sprint · find {CELLS_TO_WIN} cells, reach the pod"
        )),
        TextFont {
            font_size: FontSize::Px(14.0),
            ..default()
        },
        TextColor(Color::srgba(0.7, 0.75, 0.8, 0.6)),
    ));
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
    player.yaw -= d.x * MOUSE_SENS;
    player.pitch = (player.pitch - d.y * MOUSE_SENS).clamp(-1.45, 1.45);
    root_t.rotation = Quat::from_rotation_y(player.yaw);
    if let Ok(mut cam_t) = cam_q.single_mut() {
        cam_t.rotation = Quat::from_rotation_x(player.pitch);
    }
}

fn player_move(
    kb: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut root_q: Query<(&mut PlayerRoot, &mut Transform), Without<Camera3d>>,
    mut cam_q: Query<&mut Transform, (With<Camera3d>, Without<PlayerRoot>)>,
) {
    let Ok((mut player, mut root_t)) = root_q.single_mut() else {
        return;
    };
    let dt = time.delta_secs().min(MAX_STEP);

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
    let sprint_requested = kb.pressed(KeyCode::ShiftLeft) || kb.pressed(KeyCode::ShiftRight);
    let sprinting = update_stamina(&mut player, sprint_requested, moving, dt);
    let speed = if sprinting { SPRINT_SPEED } else { WALK_SPEED };

    if moving {
        wish = wish.normalize();
        let yaw = player.yaw;
        let fwd = Vec3::new(-yaw.sin(), 0.0, -yaw.cos());
        let right = Vec3::new(yaw.cos(), 0.0, -yaw.sin());
        let step = (fwd * wish.y + right * wish.x) * speed * dt;

        let p = root_t.translation;
        if !blocked(p.x + step.x, p.z) {
            root_t.translation.x += step.x;
        }
        if !blocked(root_t.translation.x, p.z + step.z) {
            root_t.translation.z += step.z;
        }
        // Only bob when we actually moved, not while pushing against a wall.
        if root_t.translation != p {
            player.bob += speed * dt;
        }
    }

    // subtle head-bob while moving
    if let Ok(mut cam_t) = cam_q.single_mut() {
        let lift = if moving {
            (player.bob * 7.5).sin() * 0.035
        } else {
            0.0
        };
        cam_t.translation.y = EYE_HEIGHT + lift;
    }
}

fn flashlight_flicker(
    time: Res<Time>,
    mut rng: ResMut<Rng>,
    mut flicker: ResMut<Flicker>,
    mut q: Query<&mut SpotLight, With<Flashlight>>,
) {
    flicker.next_in -= time.delta_secs();
    if flicker.next_in > 0.0 {
        return;
    }

    let roll = rng.roll();
    let (intensity, hold) = if roll < 0.06 {
        (FLASHLIGHT_LUMENS * 0.1, 0.04 + rng.roll() * 0.12) // brown-out dip
    } else if roll < 0.13 {
        (FLASHLIGHT_LUMENS * 1.5, 0.03 + rng.roll() * 0.05) // overvoltage strobe
    } else {
        (FLASHLIGHT_LUMENS, 0.6 + rng.roll() * 2.5)
    };
    flicker.next_in = hold;

    for mut light in &mut q {
        light.intensity = intensity;
    }
}

// ----------------------------------------------------------------------- alien
fn alien_ai(
    time: Res<Time>,
    mut rng: ResMut<Rng>,
    mut commands: Commands,
    sounds: Res<SoundBank>,
    player_q: Query<&Transform, (With<PlayerRoot>, Without<Alien>)>,
    mut alien_q: Query<(&mut Alien, &mut Transform), Without<PlayerRoot>>,
    mut next: ResMut<NextState<GameState>>,
) {
    let (Ok(p_t), Ok((mut alien, mut a_t))) = (player_q.single(), alien_q.single_mut()) else {
        return;
    };

    let dist = p_t.translation.distance(a_t.translation);
    let los = has_los(a_t.translation, p_t.translation);

    let dt = time.delta_secs().min(MAX_STEP);
    let was_hunting = alien.mode == AlienMode::Hunt;
    track_player(&mut alien, dist, los, dt);
    if was_hunting && alien.mode == AlienMode::Wander {
        let (ac, ar) = map::world_to_cell(a_t.translation.x, a_t.translation.z);
        alien.target = (ac, ar);
    }
    match alien.mode {
        AlienMode::Wander => {
            let (tx, tz) = map::cell_to_world(alien.target.0, alien.target.1);
            let to = Vec2::new(tx - a_t.translation.x, tz - a_t.translation.z);
            if to.length() < 0.3 {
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
        AlienMode::Hunt => {
            let alien_xz = Vec2::new(a_t.translation.x, a_t.translation.z);
            let goal = hunt_goal(alien_xz, Vec2::new(p_t.translation.x, p_t.translation.z));
            let to = goal - alien_xz;
            if to.length() > 0.01 {
                move_actor(&mut a_t, to.normalize(), ALIEN_HUNT_SPEED, dt);
                a_t.look_at(Vec3::new(goal.x, 0.0, goal.y), Vec3::Y);
            }
            // Escaping wins over being caught on the same frame.
            let escaping = matches!(*next, NextState::Pending(GameState::Escaped));
            if dist < ALIEN_CATCH_DIST && !escaping {
                audio::play_sfx(&mut commands, &sounds.screech);
                next.set(GameState::Caught);
            }
        }
    }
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
fn rotate_cells(time: Res<Time>, mut q: Query<&mut Transform, With<CellPickup>>) {
    for mut t in &mut q {
        t.rotate_y(1.2 * time.delta_secs().min(MAX_STEP));
        t.translation.y = 0.9 + (time.elapsed_secs() * 2.0 + t.translation.x).sin() * 0.1;
    }
}

fn pickups(
    mut commands: Commands,
    player_q: Query<&Transform, With<PlayerRoot>>,
    cells: Query<(Entity, &Transform), (With<CellPickup>, Without<PlayerRoot>)>,
    mut collected: ResMut<Collected>,
    sounds: Res<SoundBank>,
) {
    let Ok(p_t) = player_q.single() else {
        return;
    };
    for (e, t) in &cells {
        let d = Vec2::new(
            t.translation.x - p_t.translation.x,
            t.translation.z - p_t.translation.z,
        )
        .length();
        if d < CELL_PICKUP_DIST {
            commands.entity(e).despawn();
            collected.0 += 1;
            audio::play_sfx(&mut commands, &sounds.chime);
        }
    }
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
fn stamina_label(stamina: f32) -> String {
    let level = ((stamina / STAMINA_MAX).clamp(0.0, 1.0) * 10.0).round() as usize;
    format!("STAMINA [{}{}]", "|".repeat(level), ".".repeat(10 - level))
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

fn hud_update(
    collected: Res<Collected>,
    player_q: Query<&PlayerRoot>,
    mut cells_q: Query<&mut Text, (With<HudCells>, Without<HudStamina>)>,
    mut stamina_q: Query<(&mut Text, &mut HudStamina), (With<HudStamina>, Without<HudCells>)>,
) {
    if collected.is_changed() {
        for mut text in &mut cells_q {
            text.0 = format!("CELLS {}/{}", collected.0, CELLS_TO_WIN);
        }
    }

    if let Ok(player) = player_q.single() {
        let level = ((player.stamina / STAMINA_MAX).clamp(0.0, 1.0) * 10.0).round() as u8;
        for (mut text, mut hud) in &mut stamina_q {
            if hud.displayed_level != level {
                text.0 = stamina_label(player.stamina);
                hud.displayed_level = level;
            }
        }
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

fn show_caught(mut commands: Commands) {
    end_screen(
        &mut commands,
        &["IT FOUND YOU", "The ship goes quiet. — ENTER to try again"],
        Color::srgb(1.0, 0.25, 0.2),
        Color::srgba(0.28, 0.0, 0.0, 0.55),
    );
}

fn show_escaped(mut commands: Commands) {
    end_screen(
        &mut commands,
        &[
            "YOU ESCAPED",
            "The pod detaches into the black. — ENTER to play again",
        ],
        Color::srgb(0.35, 1.0, 0.5),
        Color::srgba(0.0, 0.2, 0.08, 0.5),
    );
}

fn show_paused(mut commands: Commands) {
    end_screen(
        &mut commands,
        &["PAUSED", "ESC or click to resume"],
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
    mats: Res<MaterialBank>,
    quality: Res<Quality>,
    mut collected: ResMut<Collected>,
    mut next: ResMut<NextState<GameState>>,
) {
    if !kb.just_pressed(KeyCode::Enter) {
        return;
    }
    for e in &round {
        commands.entity(e).despawn();
    }
    collected.0 = 0;
    spawn_player(&mut commands, &quality);
    spawn_alien(&mut commands, &mesh_bank, &mats);
    spawn_cells(&mut commands, &mesh_bank, &mats);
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
        PlayerRoot {
            yaw: 0.0,
            pitch: 0.0,
            bob: 0.0,
            stamina: STAMINA_MAX,
            sprint_exhausted: false,
        }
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
        let mut a = Alien {
            mode: AlienMode::Hunt,
            target: (0, 0),
            lost_for: 0.0,
        };
        track_player(&mut a, 5.0, false, ALIEN_LOSE_TRACK_SECS + 0.1);
        assert_eq!(a.mode, AlienMode::Wander);
    }

    #[test]
    fn hunt_starts_only_with_sight() {
        let mut a = Alien {
            mode: AlienMode::Wander,
            target: (0, 0),
            lost_for: 0.0,
        };
        track_player(&mut a, 5.0, false, 0.016);
        assert_eq!(a.mode, AlienMode::Wander, "heard, not seen");
        track_player(&mut a, ALIEN_SIGHT + 1.0, true, 0.016);
        assert_eq!(a.mode, AlienMode::Wander, "too far away");
        track_player(&mut a, ALIEN_SIGHT - 1.0, true, 0.016);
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
        let mut a = Alien {
            mode: AlienMode::Hunt,
            target: (0, 0),
            lost_for: 0.0,
        };
        let dt = 1.0 / 60.0;
        let frames = (ALIEN_LOSE_TRACK_SECS / dt) as usize;
        for _ in 0..frames - 60 {
            track_player(&mut a, 5.0, false, dt);
        }
        assert_eq!(a.mode, AlienMode::Hunt, "gave up before 10 s");
        track_player(&mut a, 5.0, true, dt);
        assert_eq!(a.lost_for, 0.0, "regaining sight resets the timer");
        for _ in 0..frames + 60 {
            track_player(&mut a, 5.0, false, dt);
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
