//! Best-time persistence: one number in a text file under the user's data
//! directory. Every failure is non-fatal; the game just forgets the record.

#[cfg(not(target_arch = "wasm32"))]
use std::{env, fs, path::PathBuf};

#[cfg(not(target_arch = "wasm32"))]
fn path(name: &str) -> Option<PathBuf> {
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("derelict").join(name))
}

/// A stored time is a positive, finite number of seconds.
pub fn parse(text: &str) -> Option<f32> {
    let secs: f32 = text.trim().parse().ok()?;
    (secs.is_finite() && secs > 0.0).then_some(secs)
}

pub fn load() -> Option<f32> {
    parse(&read("best_time")?)
}

pub fn store(secs: f32) {
    write("best_time", &format!("{secs:.2}\n"));
}

/// Contents of a file in the data directory, if present.
#[cfg(not(target_arch = "wasm32"))]
pub fn read(name: &str) -> Option<String> {
    fs::read_to_string(path(name)?).ok()
}

/// The browser build has no data directory: nothing is remembered.
#[cfg(target_arch = "wasm32")]
pub fn read(_name: &str) -> Option<String> {
    None
}

/// The browser build has no data directory: writes are dropped.
#[cfg(target_arch = "wasm32")]
pub fn write(_name: &str, _text: &str) {}

/// Best-effort write into the data directory.
#[cfg(not(target_arch = "wasm32"))]
pub fn write(name: &str, text: &str) {
    let Some(path) = path(name) else { return };
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, text));
    if let Err(err) = written {
        bevy::log::warn!("could not save {name} to {}: {err}", path.display());
    }
}

pub fn is_new_best(best: Option<f32>, time: f32) -> bool {
    best.map_or(true, |b| time < b)
}

/// `MM:SS.t`
pub fn format_time(secs: f32) -> String {
    let tenths = (secs.max(0.0) * 10.0).floor() as u32;
    format!("{:02}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_only_positive_finite_seconds() {
        assert_eq!(parse("83.5\n"), Some(83.5));
        assert_eq!(parse(" 12 "), Some(12.0));
        for bad in ["", "abc", "0", "-3", "NaN", "inf"] {
            assert_eq!(parse(bad), None, "{bad:?} should be rejected");
        }
    }

    #[test]
    fn a_faster_run_or_the_first_run_is_a_new_best() {
        assert!(is_new_best(None, 90.0));
        assert!(is_new_best(Some(90.0), 80.0));
        assert!(!is_new_best(Some(90.0), 90.0));
        assert!(!is_new_best(Some(90.0), 100.0));
    }

    #[test]
    fn time_formats_as_minutes_seconds_tenths() {
        assert_eq!(format_time(0.0), "00:00.0");
        assert_eq!(format_time(83.57), "01:23.5");
        assert_eq!(format_time(601.0), "10:01.0");
        assert_eq!(format_time(-5.0), "00:00.0");
    }
}
