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

/// `DERELICT_STATS` is on for anything but empty, "0" or "false".
fn flag_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        !(v.is_empty() || v == "0" || v.eq_ignore_ascii_case("false"))
    })
}

/// A usable run limit: finite and positive. NaN would never exit and a
/// negative value would exit on the first frame.
fn parse_run_secs(value: Option<&str>) -> Option<f32> {
    value?
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|s| s.is_finite() && *s > 0.0)
}

/// Seconds of play before the app exits by itself.
#[derive(Resource)]
struct RunLimit(f32);

pub struct PerfPlugin;

impl Plugin for PerfPlugin {
    fn build(&self, app: &mut App) {
        if flag_enabled(std::env::var("DERELICT_STATS").ok().as_deref()) {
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

        if let Some(secs) = parse_run_secs(std::env::var("DERELICT_RUN_SECS").ok().as_deref()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_flag_ignores_off_values() {
        assert!(flag_enabled(Some("1")));
        assert!(flag_enabled(Some("true")));
        assert!(!flag_enabled(None));
        assert!(!flag_enabled(Some("")));
        assert!(!flag_enabled(Some("0")));
        assert!(!flag_enabled(Some(" False ")));
    }

    #[test]
    fn run_limit_rejects_unusable_values() {
        assert_eq!(parse_run_secs(Some("2.5")), Some(2.5));
        assert_eq!(parse_run_secs(Some(" 10 ")), Some(10.0));
        for bad in ["nan", "inf", "-1", "0", "abc", ""] {
            assert_eq!(parse_run_secs(Some(bad)), None, "{bad}");
        }
        assert_eq!(parse_run_secs(None), None);
    }
}
