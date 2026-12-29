//! Persistent state for shared Chrome worker tabs and default Google Flow project reuse.
//! Prevents opening a new browser tab or creating a junk Flow project on every CLI invocation.

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebChromeState {
    pub gemini_worker_target_id: Option<String>,
    pub flow_worker_target_id: Option<String>,
    pub flow_default_project_url: Option<String>,
    pub flow_default_account: Option<u32>,
}

pub fn state_file_path() -> PathBuf {
    if let Ok(custom) = env::var("AGENTWATCHER_WEB_STATE_FILE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    web_chrome_data_dir().join("state.json")
}

pub fn web_chrome_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
            let trimmed = local_app_data.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("AgentWatcher")
                    .join("web-chrome");
            }
        }
    }
    if let Ok(home) = env::var("HOME").or_else(|_| env::var("USERPROFILE")) {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".agentwatcher")
                .join("web-chrome");
        }
    }
    env::temp_dir().join("AgentWatcher").join("web-chrome")
}

pub fn load_state() -> WebChromeState {
    let path = state_file_path();
    let Ok(raw) = fs::read(&path) else {
        return WebChromeState::default();
    };
    serde_json::from_slice(&raw).unwrap_or_default()
}

pub fn save_state(state: &WebChromeState) {
    let path = state_file_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(bytes) = serde_json::to_vec_pretty(state) else {
        return;
    };
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn update_state<F: FnOnce(&mut WebChromeState)>(f: F) {
    let mut state = load_state();
    f(&mut state);
    save_state(&state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_web_chrome_state_via_env_override() {
        let path = env::temp_dir().join(format!("aw-web-state-{}.json", uuid::Uuid::new_v4()));
        env::set_var("AGENTWATCHER_WEB_STATE_FILE", &path);
        update_state(|s| {
            s.flow_worker_target_id = Some("T_FLOW_W1".to_string());
            s.flow_default_project_url =
                Some("https://flow.google.com/u/1/project/default-1".to_string());
            s.flow_default_account = Some(1);
        });
        let loaded = load_state();
        assert_eq!(loaded.flow_worker_target_id.as_deref(), Some("T_FLOW_W1"));
        assert_eq!(
            loaded.flow_default_project_url.as_deref(),
            Some("https://flow.google.com/u/1/project/default-1")
        );
        assert_eq!(loaded.flow_default_account, Some(1));
        env::remove_var("AGENTWATCHER_WEB_STATE_FILE");
        let _ = fs::remove_file(&path);
    }
}
