use std::fs;
use std::path::PathBuf;

use crate::models::{Account, LauncherState};

pub fn app_data_dir() -> PathBuf {
    let dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".vynxlauncher")
        .join("launcher");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn default_minecraft_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".minecraft")
}

pub fn state_file_path() -> PathBuf {
    app_data_dir().join("state.json")
}

pub fn load_state() -> LauncherState {
    let path = state_file_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(parsed) = serde_json::from_str::<LauncherState>(&raw) {
            return parsed;
        }
    }
    LauncherState::default()
}

pub fn save_state(state: &LauncherState) {
    let path = state_file_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn get_active_account(state: &LauncherState) -> Option<&Account> {
    if let Some(ref id) = state.active_account_id {
        if let Some(acc) = state.accounts.iter().find(|a| &a.id == id) {
            return Some(acc);
        }
    }
    state.accounts.first()
}

pub fn upsert_account(state: &mut LauncherState, account: Account, make_active: bool) {
    let id = account.id.clone();
    if let Some(existing) = state.accounts.iter_mut().find(|a| a.id == id) {
        *existing = account;
    } else {
        state.accounts.push(account);
    }
    if make_active || state.active_account_id.is_none() {
        state.active_account_id = Some(id);
    }
    save_state(state);
}

pub fn remove_account(state: &mut LauncherState, id: &str) {
    state.accounts.retain(|a| a.id != id);
    if state.active_account_id.as_deref() == Some(id) {
        state.active_account_id = state.accounts.first().map(|a| a.id.clone());
    }
    save_state(state);
}
