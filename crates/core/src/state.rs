//! Persistent non-config runtime state in `$XDG_STATE_HOME/almari/state.json`.
//!
//! State tracks one-time lifecycle events ("What's New" after an upgrade,
//! first-run onboarding) and rate-limits background network checks.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// What the frontend should show on launch based on persisted state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAction {
    /// `last_seen_version` differs from the running version.
    ShowWhatsNew,
    /// Brand-new install: show the onboarding tutorial.
    ShowTutorial,
    Nothing,
}

/// Persistent UI/lifecycle state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlmariState {
    /// Last version the user acknowledged. `None` triggers first-run onboarding.
    pub last_seen_version: Option<String>,
    pub tutorial_completed: bool,
    /// Unix timestamp of the last GitHub self-update check (rate-limiting).
    pub last_self_update_check: Option<u64>,
    /// Unix timestamp of the last background application update check.
    pub last_apps_update_check: Option<u64>,
}

impl AlmariState {
    /// Decide which one-time launch view should be shown for `current_version`.
    pub fn launch_action(&self, current_version: &str) -> LaunchAction {
        match self.last_seen_version.as_deref() {
            Some(previous) if previous != current_version => LaunchAction::ShowWhatsNew,
            Some(_) => LaunchAction::Nothing,
            None => {
                if self.tutorial_completed {
                    LaunchAction::Nothing
                } else {
                    LaunchAction::ShowTutorial
                }
            }
        }
    }

    /// True when an upgrade from another version should trigger "What's New".
    pub fn needs_whats_new(&self, current_version: &str) -> bool {
        matches!(
            self.last_seen_version.as_deref(),
            Some(previous) if previous != current_version
        )
    }

    /// True on a brand-new install before the onboarding tutorial is completed.
    pub fn needs_tutorial(&self, current_version: &str) -> bool {
        self.last_seen_version.is_none()
            && !self.tutorial_completed
            && !current_version.is_empty()
    }

    pub fn mark_version_seen(&mut self, current_version: &str) {
        self.last_seen_version = Some(current_version.to_string());
    }

    pub fn complete_tutorial(&mut self) {
        self.tutorial_completed = true;
    }

    pub fn mark_self_update_check(&mut self, now_unix: u64) {
        self.last_self_update_check = Some(now_unix);
    }

    pub fn mark_apps_update_check(&mut self, now_unix: u64) {
        self.last_apps_update_check = Some(now_unix);
    }

    /// True when `min_interval_secs` have elapsed since the last self-update
    /// check (or no check has ever run).
    pub fn self_update_check_due(&self, now_unix: u64, min_interval_secs: u64) -> bool {
        match self.last_self_update_check {
            None => true,
            Some(last) => now_unix.saturating_sub(last) >= min_interval_secs,
        }
    }

    /// True when the configured app update interval has elapsed.
    pub fn apps_update_check_due(&self, now_unix: u64, interval_mins: u64) -> bool {
        if interval_mins == 0 {
            return true;
        }
        match self.last_apps_update_check {
            None => true,
            Some(last) => now_unix.saturating_sub(last) >= interval_mins.saturating_mul(60),
        }
    }
}

/// Current Unix timestamp in seconds.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Load state from an explicit path. Missing or corrupt files yield defaults.
pub fn load_state_from(path: &Path) -> AlmariState {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => AlmariState::default(),
    }
}

/// Save state atomically to an explicit path.
pub fn save_state_to(path: &Path, state: &AlmariState) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    crate::config::write_atomic(path, &json)
}

/// Load state from the user's default state path.
pub fn load_state() -> AlmariState {
    load_state_from(&crate::paths::state_path())
}

/// Save state to the user's default state path.
pub fn save_state(state: &AlmariState) -> io::Result<()> {
    save_state_to(&crate::paths::state_path(), state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "almari-state-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("state.json")
    }

    #[test]
    fn brand_new_install_triggers_tutorial() {
        let state = AlmariState::default();
        assert_eq!(state.launch_action("0.2.0"), LaunchAction::ShowTutorial);
        assert!(state.needs_tutorial("0.2.0"));
        assert!(!state.needs_whats_new("0.2.0"));
        assert!(state.last_seen_version.is_none());
    }

    #[test]
    fn upgrade_from_older_version_triggers_whats_new() {
        let state = AlmariState {
            last_seen_version: Some("0.1.0".to_string()),
            tutorial_completed: true,
            ..AlmariState::default()
        };
        assert_eq!(state.launch_action("0.2.0"), LaunchAction::ShowWhatsNew);
        assert!(state.needs_whats_new("0.2.0"));
        assert!(!state.needs_tutorial("0.2.0"));

        let current = AlmariState {
            last_seen_version: Some("0.2.0".to_string()),
            tutorial_completed: true,
            ..AlmariState::default()
        };
        assert_eq!(current.launch_action("0.2.0"), LaunchAction::Nothing);
    }

    #[test]
    fn completing_tutorial_and_marking_version_suppresses_repeat_prompts() {
        let mut state = AlmariState::default();
        state.mark_version_seen("0.2.0");
        state.complete_tutorial();
        assert_eq!(state.launch_action("0.2.0"), LaunchAction::Nothing);
        assert!(!state.needs_tutorial("0.2.0"));
        assert!(!state.needs_whats_new("0.2.0"));
        // A subsequent upgrade triggers What's New even though the tutorial is done.
        state.mark_version_seen("0.2.0");
        assert_eq!(state.launch_action("0.3.0"), LaunchAction::ShowWhatsNew);
    }

    #[test]
    fn state_roundtrips_and_rate_limits_checks() {
        let path = temp_path("roundtrip");
        assert_eq!(load_state_from(&path), AlmariState::default());
        let mut state = AlmariState::default();
        state.mark_version_seen("0.2.0");
        state.complete_tutorial();
        state.mark_self_update_check(1_000);
        state.mark_apps_update_check(2_000);
        save_state_to(&path, &state).unwrap();
        assert_eq!(load_state_from(&path), state);

        assert!(!state.self_update_check_due(1_000 + 3600, 6 * 3600));
        assert!(state.self_update_check_due(1_000 + 6 * 3600, 6 * 3600));
        assert!(!state.apps_update_check_due(2_000 + 60, 360));
        assert!(state.apps_update_check_due(2_000 + 360 * 60, 360));

        // Corrupt JSON silently degrades to defaults.
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load_state_from(&path), AlmariState::default());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
