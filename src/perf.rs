//! Opt-in performance instrumentation.
//!
//! The game ships with no HUD clutter, so measuring frame time is opt-in:
//!
//! * `DERELICT_STATS=1` logs FPS and frame time once a second.
//! * `DERELICT_RUN_SECS=<n>` exits after `n` seconds, so a benchmark run can be
//!   scripted without `timeout` (which also kills the process mid-frame).
//!
//! Both are read once at startup and cost nothing when unset.

use bevy::diagnostic::{FrameTimeDiagnosticsPlugin, LogDiagnosticsPlugin};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use std::time::Duration;

/// Seconds of play before the app exits by itself.
#[derive(Resource)]
struct RunLimit(f32);

pub struct PerfPlugin;

impl Plugin for PerfPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var_os("DERELICT_STATS").is_some() {
            app.add_plugins((
                FrameTimeDiagnosticsPlugin::default(),
                LogDiagnosticsPlugin {
                    debug: false,
                    wait_duration: Duration::from_secs(1),
                    filter: Some(HashSet::from([
                        FrameTimeDiagnosticsPlugin::FPS,
                        FrameTimeDiagnosticsPlugin::FRAME_TIME,
                    ])),
                },
            ));
        }

        if let Some(secs) = std::env::var("DERELICT_RUN_SECS")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
        {
            app.insert_resource(RunLimit(secs))
                .add_systems(Update, exit_after_limit);
        }
    }
}

fn exit_after_limit(time: Res<Time>, limit: Res<RunLimit>, mut exit: MessageWriter<AppExit>) {
    if time.elapsed_secs() >= limit.0 {
        exit.write(AppExit::Success);
    }
}
