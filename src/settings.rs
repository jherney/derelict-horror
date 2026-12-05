//! Settings screen (mouse sensitivity, master volume, brightness), reachable
//! with O from the title menu and the pause screen. Values persist in a small
//! `key=value` text file next to the best time.

use bevy::{audio::Volume, prelude::*};

use crate::{end_screen, save, GameState, Message};

/// Ambient light level at brightness 1.0.
const BASE_AMBIENT: f32 = 6.0;

#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Multiplier on the base mouse sensitivity.
    pub sensitivity: f32,
    /// Master volume, 0..=1.
    pub volume: f32,
    /// Multiplier on the ambient light.
    pub brightness: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sensitivity: 1.0,
            volume: 1.0,
            brightness: 1.0,
        }
    }
}

const SENS_RANGE: (f32, f32, f32) = (0.25, 3.0, 0.25);
const VOLUME_RANGE: (f32, f32, f32) = (0.0, 1.0, 0.1);
const BRIGHT_RANGE: (f32, f32, f32) = (0.5, 2.0, 0.1);

/// Step `value` by `dir` steps, clamped to `[min, max]` and rounded to two
/// decimals so repeated presses do not drift.
fn nudge(value: f32, dir: i32, (min, max, step): (f32, f32, f32)) -> f32 {
    let next = (value + dir as f32 * step).clamp(min, max);
    (next * 100.0).round() / 100.0
}

impl Settings {
    fn clamped(self) -> Self {
        let fit = |v: f32, (min, max, _): (f32, f32, f32), default: f32| {
            if v.is_finite() {
                v.clamp(min, max)
            } else {
                default
            }
        };
        Self {
            sensitivity: fit(self.sensitivity, SENS_RANGE, 1.0),
            volume: fit(self.volume, VOLUME_RANGE, 1.0),
            brightness: fit(self.brightness, BRIGHT_RANGE, 1.0),
        }
    }

    fn adjust(&mut self, row: usize, dir: i32) {
        match row {
            0 => self.sensitivity = nudge(self.sensitivity, dir, SENS_RANGE),
            1 => self.volume = nudge(self.volume, dir, VOLUME_RANGE),
            _ => self.brightness = nudge(self.brightness, dir, BRIGHT_RANGE),
        }
    }
}

const ROWS: usize = 3;

/// Unknown keys and unparsable values are ignored; values are clamped.
pub fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Ok(v) = value.trim().parse::<f32>() else {
            continue;
        };
        match key.trim() {
            "sensitivity" => s.sensitivity = v,
            "volume" => s.volume = v,
            "brightness" => s.brightness = v,
            _ => {}
        }
    }
    s.clamped()
}

pub fn format(s: &Settings) -> String {
    format!(
        "sensitivity={:.2}\nvolume={:.2}\nbrightness={:.2}\n",
        s.sensitivity, s.volume, s.brightness
    )
}

pub fn load() -> Settings {
    save::read("settings").map_or_else(Settings::default, |t| parse(&t))
}

fn store(s: &Settings) {
    save::write("settings", &format(s));
}

/// Where to go back to when the settings screen closes.
#[derive(Resource)]
struct SettingsReturn(GameState);

#[derive(Resource, Default)]
struct SettingsRow(usize);

pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(load())
            .init_resource::<SettingsRow>()
            .insert_resource(SettingsReturn(GameState::Menu))
            .add_systems(Update, (open, apply))
            .add_systems(OnEnter(GameState::Settings), show)
            .add_systems(OnExit(GameState::Settings), clear)
            .add_systems(Update, edit.run_if(in_state(GameState::Settings)));
    }
}

/// O opens the settings from the title menu and the pause screen.
fn open(
    kb: Res<ButtonInput<KeyCode>>,
    state: Res<State<GameState>>,
    mut back: ResMut<SettingsReturn>,
    mut next: ResMut<NextState<GameState>>,
) {
    if kb.just_pressed(KeyCode::KeyO) && matches!(state.get(), GameState::Menu | GameState::Paused)
    {
        back.0 = state.get().clone();
        next.set(GameState::Settings);
    }
}

fn edit(
    kb: Res<ButtonInput<KeyCode>>,
    mut settings: ResMut<Settings>,
    mut row: ResMut<SettingsRow>,
    back: Res<SettingsReturn>,
    mut next: ResMut<NextState<GameState>>,
    mut commands: Commands,
    messages: Query<Entity, With<Message>>,
) {
    if kb.just_pressed(KeyCode::Escape) || kb.just_pressed(KeyCode::KeyO) {
        store(&settings);
        next.set(back.0.clone());
        return;
    }
    let mut changed = false;
    if kb.just_pressed(KeyCode::ArrowDown) {
        row.0 = (row.0 + 1) % ROWS;
        changed = true;
    }
    if kb.just_pressed(KeyCode::ArrowUp) {
        row.0 = (row.0 + ROWS - 1) % ROWS;
        changed = true;
    }
    let dir = i32::from(kb.just_pressed(KeyCode::ArrowRight))
        - i32::from(kb.just_pressed(KeyCode::ArrowLeft));
    if dir != 0 {
        settings.adjust(row.0, dir);
        changed = true;
    }
    if changed {
        for e in &messages {
            commands.entity(e).despawn();
        }
        draw(&mut commands, &settings, row.0);
    }
}

fn show(mut commands: Commands, settings: Res<Settings>, mut row: ResMut<SettingsRow>) {
    row.0 = 0;
    draw(&mut commands, &settings, 0);
}

fn clear(mut commands: Commands, messages: Query<Entity, With<Message>>) {
    for e in &messages {
        commands.entity(e).despawn();
    }
}

fn draw(commands: &mut Commands, s: &Settings, row: usize) {
    let lines = [
        format!("Mouse sensitivity  {:.2}x", s.sensitivity),
        format!("Master volume      {:.0}%", s.volume * 100.0),
        format!("Brightness         {:.0}%", s.brightness * 100.0),
    ];
    let marked: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| format!("{} {l}", if i == row { ">" } else { " " }))
        .collect();
    let mut all: Vec<&str> = vec!["SETTINGS"];
    all.extend(marked.iter().map(String::as_str));
    all.push("UP/DOWN select · LEFT/RIGHT adjust · O or ESC to go back");
    end_screen(
        commands,
        &all,
        Color::srgb(0.8, 0.85, 0.9),
        Color::srgba(0.0, 0.0, 0.0, 0.8),
    );
}

/// Push the settings into the engine whenever they change.
fn apply(
    settings: Res<Settings>,
    mut volume: ResMut<GlobalVolume>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    if settings.is_changed() {
        volume.volume = Volume::Linear(settings.volume);
        ambient.brightness = BASE_AMBIENT * settings.brightness;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nudge_steps_and_clamps() {
        assert_eq!(nudge(1.0, 1, SENS_RANGE), 1.25);
        assert_eq!(nudge(0.25, -1, SENS_RANGE), 0.25);
        assert_eq!(nudge(3.0, 1, SENS_RANGE), 3.0);
        assert_eq!(nudge(0.9, 1, VOLUME_RANGE), 1.0);
        // No float drift after many presses.
        let mut v = 1.0;
        for _ in 0..7 {
            v = nudge(v, -1, VOLUME_RANGE);
        }
        assert_eq!(v, 0.3);
    }

    #[test]
    fn parse_clamps_ignores_junk_and_round_trips() {
        let s = parse("sensitivity=9\nvolume=-1\nbrightness=abc\nfoo=1\nnoequals\n");
        assert_eq!(s.sensitivity, 3.0);
        assert_eq!(s.volume, 0.0);
        assert_eq!(s.brightness, 1.0);
        assert_eq!(parse(""), Settings::default());
        assert_eq!(parse("volume=NaN\n").volume, 1.0);
        let custom = Settings {
            sensitivity: 1.75,
            volume: 0.4,
            brightness: 1.3,
        };
        assert_eq!(parse(&format(&custom)), custom);
    }

    #[test]
    fn adjust_targets_the_selected_row() {
        let mut s = Settings::default();
        s.adjust(0, 1);
        s.adjust(1, -1);
        s.adjust(2, 1);
        assert_eq!((s.sensitivity, s.volume, s.brightness), (1.25, 0.9, 1.1));
    }
}
