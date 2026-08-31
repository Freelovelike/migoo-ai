mod auto_login;
mod cdp;
mod chrome;
mod secret;
#[cfg(windows)]
mod win_launch;
#[cfg(windows)]
mod win_signin;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

use crate::auto_login::LoginJob;
use crate::chrome::{
    detect_chrome_path, launch, open_in_explorer, profile_dir, remove_dir_retry, reset_session_files,
    resolve_chrome_path, running_info, seed_profile, stop, LaunchSpec,
};

const DEFAULT_URL: &str = "https://migoo.ai/";
const PALETTE: [&str; 8] = [
    "#e25b2a", "#2f6f5e", "#c9a227", "#3d5a80", "#7c4a3a", "#5c4d7a", "#2c5f7c", "#8a3d55",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    id: String,
    name: String,
    color: String,
    created_at: u64,
    last_launched_at: Option<u64>,
    #[serde(default)]
    note: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    password_enc: String,
    #[serde(default)]
    recovery_email: String,
    #[serde(default = "default_true")]
    auto_login: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreData {
    #[serde(default)]
    chrome_path: Option<String>,
    #[serde(default = "default_url")]
    start_url: String,
    #[serde(default = "default_width")]
    window_width: u32,
    #[serde(default = "default_height")]
    window_height: u32,
    #[serde(default = "default_stagger")]
    stagger_ms: u64,
    #[serde(default = "default_true")]
    auto_login: bool,
    /// continue = 以该 Google 账号登录 Chrome；skip = 不登录的情况下使用
    #[serde(default = "default_chrome_signin")]
    chrome_signin: String,
    #[serde(default)]
    profiles: Vec<Profile>,
}

fn default_url() -> String {
    DEFAULT_URL.into()
}
fn default_width() -> u32 {
    1280
}
fn default_height() -> u32 {
    840
}
fn default_stagger() -> u64 {
    550
}
fn default_true() -> bool {
    true
}
fn default_chrome_signin() -> String {
    "skip".into()
}

impl Default for StoreData {
    fn default() -> Self {
        Self {
            chrome_path: None,
            start_url: default_url(),
            window_width: default_width(),
            window_height: default_height(),
            stagger_ms: default_stagger(),
            auto_login: true,
            chrome_signin: default_chrome_signin(),
            profiles: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileView {
    id: String,
    name: String,
    color: String,
    created_at: u64,
    last_launched_at: Option<u64>,
    note: String,
    email: String,
    recovery_email: String,
    has_password: bool,
    auto_login: bool,
    login_status: String,
    login_message: String,
    running: bool,
    pid_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    chrome_path: Option<String>,
    detected_chrome_path: Option<String>,
    chrome_found: bool,
    start_url: String,
    window_width: u32,
    window_height: u32,
    stagger_ms: u64,
    auto_login: bool,
    chrome_signin: String,
    profiles: Vec<ProfileView>,
    running_count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    chrome_path: Option<String>,
    start_url: Option<String>,
    window_width: Option<u32>,
    window_height: Option<u32>,
    stagger_ms: Option<u64>,
    auto_login: Option<bool>,
    chrome_signin: Option<String>,
}

pub(crate) struct AppState {
    data_file: PathBuf,
    profiles_root: PathBuf,
    inner: Mutex<StoreData>,
    login_tx: Sender<LoginJob>,
    login_status: Mutex<HashMap<String, (String, String)>>,
}

impl AppState {
    pub(crate) fn set_login_status(&self, id: &str, status: &str, message: &str) {
        if let Ok(mut map) = self.login_status.lock() {
            map.insert(id.to_string(), (status.to_string(), message.to_string()));
        }
    }

    fn login_status_of(&self, id: &str) -> (String, String) {
        self.login_status
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned())
            .unwrap_or_else(|| ("idle".into(), String::new()))
    }

    fn load(app: &AppHandle, login_tx: Sender<LoginJob>) -> Result<Self, String> {
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法解析应用数据目录：{e}"))?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let profiles_root = dir.join("chrome-profiles");
        fs::create_dir_all(&profiles_root).map_err(|e| e.to_string())?;
        let data_file = dir.join("state.json");
        let data = if data_file.exists() {
            let text = fs::read_to_string(&data_file).map_err(|e| e.to_string())?;
            serde_json::from_str(&text).unwrap_or_default()
        } else {
            StoreData::default()
        };
        Ok(Self {
            data_file,
            profiles_root,
            inner: Mutex::new(data),
            login_tx,
            login_status: Mutex::new(HashMap::new()),
        })
    }

    fn save(&self, data: &StoreData) -> Result<(), String> {
        let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
        fs::write(&self.data_file, json).map_err(|e| format!("保存状态失败：{e}"))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, StoreData>, String> {
        self.inner
            .lock()
            .map_err(|_| "内部状态锁损坏，请重启应用".into())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn validate_url(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.starts_with("https://") || u.starts_with("http://") {
        Ok(u.to_string())
    } else {
        Err("起始网址必须以 http:// 或 https:// 开头".into())
    }
}

fn next_color(len: usize) -> String {
    PALETTE[len % PALETTE.len()].to_string()
}

fn profile_email(profile: &Profile) -> String {
    let email = profile.email.trim();
    if !email.is_empty() {
        return email.to_string();
    }
    let note = profile.note.trim();
    if note.contains('@') {
        return note.to_string();
    }
    String::new()
}

fn credentials_for(profile: &Profile) -> Result<Option<(String, String, String)>, String> {
    let email = profile_email(profile);
    if email.is_empty() || profile.password_enc.is_empty() {
        return Ok(None);
    }
    let password = secret::decrypt(&profile.password_enc)?;
    if password.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        email,
        password,
        profile.recovery_email.clone(),
    )))
}

fn encode_password(password: Option<String>) -> Result<Option<String>, String> {
    match password {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(secret::encrypt(trimmed)?))
            }
        }
        None => Ok(None),
    }
}

fn next_window_name(profiles: &[Profile]) -> String {
    let mut max_n = 0u32;
    for p in profiles {
        if let Some(rest) = p.name.strip_prefix("窗口 ") {
            if let Ok(n) = rest.trim().parse::<u32>() {
                max_n = max_n.max(n);
            }
        }
    }
    format!("窗口 {}", max_n + 1)
}

fn to_snapshot(state: &AppState) -> Result<Snapshot, String> {
    let data = state.lock()?.clone();
    let detected = detect_chrome_path().map(|p| p.display().to_string());
    let override_path = data
        .chrome_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let chrome_found = resolve_chrome_path(override_path).is_ok();

    let mut profiles = Vec::with_capacity(data.profiles.len());
    let mut running_count = 0usize;
    for p in &data.profiles {
        let dir = profile_dir(&state.profiles_root, &p.id);
        let info = running_info(&p.id, &dir);
        if info.running {
            running_count += 1;
        }
        let (login_status, login_message) = state.login_status_of(&p.id);
        profiles.push(ProfileView {
            id: p.id.clone(),
            name: p.name.clone(),
            color: p.color.clone(),
            created_at: p.created_at,
            last_launched_at: p.last_launched_at,
            note: p.note.clone(),
            email: profile_email(p),
            recovery_email: p.recovery_email.clone(),
            has_password: !p.password_enc.is_empty(),
            auto_login: p.auto_login,
            login_status,
            login_message,
            running: info.running,
            pid_count: info.pid_count,
        });
    }

    Ok(Snapshot {
        chrome_path: data.chrome_path,
        detected_chrome_path: detected,
        chrome_found,
        start_url: data.start_url,
        window_width: data.window_width,
        window_height: data.window_height,
        stagger_ms: data.stagger_ms,
        auto_login: data.auto_login,
        chrome_signin: data.chrome_signin,
        profiles,
        running_count,
    })
}

fn launch_one(app: &AppHandle, id: &str, index_hint: usize) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (chrome_override, start_url, width, height, name, creds, should_login, chrome_signin) = {
        let data = state.lock()?;
        let profile = data
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| "找不到这个窗口配置".to_string())?;
        let should_login = data.auto_login && profile.auto_login;
        let creds = if should_login {
            credentials_for(profile)
        } else {
            Ok(None)
        };
        (
            data.chrome_path.clone(),
            data.start_url.clone(),
            data.window_width,
            data.window_height,
            profile.name.clone(),
            creds,
            should_login,
            data.chrome_signin.clone(),
        )
    };

    let chrome = resolve_chrome_path(chrome_override.as_deref())?;
    let dir = profile_dir(&state.profiles_root, id);
    let already_running = running_info(id, &dir).running;

    if !already_running {
        seed_profile(&dir, &name, &start_url)?;
    }

    let offset = (index_hint % 10) as i32;
    launch(LaunchSpec {
        chrome: &chrome,
        user_data_dir: &dir,
        profile_id: id,
        url: &start_url,
        width,
        height,
        position: (48 + offset * 36, 32 + offset * 28),
    })?;

    for _ in 0..12 {
        if running_info(id, &dir).running {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }

    if !already_running && should_login {
        match creds {
            Ok(Some((email, password, recovery_email))) => {
                let busy = state.login_status_of(id).0 == "loggingIn";
                if !busy {
                    state.set_login_status(id, "loggingIn", "正在自动登录 Google…");
                    let _ = state.login_tx.send(LoginJob {
                        profile_id: id.to_string(),
                        user_data_dir: dir,
                        email,
                        password,
                        recovery_email,
                        chrome_signin_continue: chrome_signin != "skip",
                    });
                }
            }
            Ok(None) => {}
            Err(err) => {
                state.set_login_status(id, "failed", &err);
            }
        }
    }

    let mut data = state.lock()?;
    if let Some(profile) = data.profiles.iter_mut().find(|p| p.id == id) {
        profile.last_launched_at = Some(now_ms());
    }
    state.save(&data)?;
    Ok(())
}

#[tauri::command]
fn get_snapshot(state: State<AppState>) -> Result<Snapshot, String> {
    to_snapshot(&state)
}

#[tauri::command]
fn create_profile(
    state: State<AppState>,
    name: Option<String>,
    color: Option<String>,
    note: Option<String>,
    email: Option<String>,
    password: Option<String>,
    recovery_email: Option<String>,
    auto_login: Option<bool>,
) -> Result<Snapshot, String> {
    let mut data = state.lock()?;
    let id = uuid::Uuid::new_v4().to_string();
    let resolved_name = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| next_window_name(&data.profiles));
    let resolved_color = color
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| next_color(data.profiles.len()));
    let resolved_note = note.unwrap_or_default();
    let mut resolved_email = email.unwrap_or_default().trim().to_string();
    if resolved_email.is_empty() && resolved_note.contains('@') {
        resolved_email = resolved_note.trim().to_string();
    }
    data.profiles.push(Profile {
        id,
        name: resolved_name,
        color: resolved_color,
        created_at: now_ms(),
        last_launched_at: None,
        note: resolved_note,
        email: resolved_email,
        password_enc: encode_password(password)?.unwrap_or_default(),
        recovery_email: recovery_email.unwrap_or_default().trim().to_string(),
        auto_login: auto_login.unwrap_or(true),
    });
    state.save(&data)?;
    drop(data);
    to_snapshot(&state)
}

#[tauri::command]
fn create_profiles(state: State<AppState>, count: u32) -> Result<Snapshot, String> {
    if count == 0 || count > 30 {
        return Err("一次最多新建 30 个窗口".into());
    }
    let mut data = state.lock()?;
    for _ in 0..count {
        let id = uuid::Uuid::new_v4().to_string();
        let name = next_window_name(&data.profiles);
        let color = next_color(data.profiles.len());
        data.profiles.push(Profile {
            id,
            name,
            color,
            created_at: now_ms(),
            last_launched_at: None,
            note: String::new(),
            email: String::new(),
            password_enc: String::new(),
            recovery_email: String::new(),
            auto_login: true,
        });
    }
    state.save(&data)?;
    drop(data);
    to_snapshot(&state)
}

#[tauri::command]
fn update_profile(
    state: State<AppState>,
    id: String,
    name: Option<String>,
    color: Option<String>,
    note: Option<String>,
    email: Option<String>,
    password: Option<String>,
    recovery_email: Option<String>,
    auto_login: Option<bool>,
) -> Result<Snapshot, String> {
    let encoded = encode_password(password)?;
    let mut data = state.lock()?;
    let profile = data
        .profiles
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| "找不到这个窗口配置".to_string())?;
    if let Some(n) = name {
        let n = n.trim();
        if !n.is_empty() {
            profile.name = n.to_string();
        }
    }
    if let Some(c) = color {
        let c = c.trim();
        if !c.is_empty() {
            profile.color = c.to_string();
        }
    }
    if let Some(n) = note {
        profile.note = n;
    }
    if let Some(e) = email {
        profile.email = e.trim().to_string();
    }
    if let Some(enc) = encoded {
        profile.password_enc = enc;
    }
    if let Some(r) = recovery_email {
        profile.recovery_email = r.trim().to_string();
    }
    if let Some(flag) = auto_login {
        profile.auto_login = flag;
    }
    if profile.email.is_empty() && profile.note.contains('@') {
        profile.email = profile.note.trim().to_string();
    }
    state.save(&data)?;
    drop(data);
    to_snapshot(&state)
}

#[tauri::command]
fn delete_profile(state: State<AppState>, id: String) -> Result<Snapshot, String> {
    let dir = profile_dir(&state.profiles_root, &id);
    stop(&id, &dir)?;
    remove_dir_retry(&dir)?;
    let mut data = state.lock()?;
    data.profiles.retain(|p| p.id != id);
    state.save(&data)?;
    drop(data);
    to_snapshot(&state)
}

#[tauri::command]
fn launch_profile(app: AppHandle, state: State<AppState>, id: String) -> Result<Snapshot, String> {
    let index = {
        let data = state.lock()?;
        data.profiles.iter().position(|p| p.id == id).unwrap_or(0)
    };
    launch_one(&app, &id, index)?;
    to_snapshot(&state)
}

#[tauri::command]
fn stop_profile(state: State<AppState>, id: String) -> Result<Snapshot, String> {
    let dir = profile_dir(&state.profiles_root, &id);
    stop(&id, &dir)?;
    to_snapshot(&state)
}

#[tauri::command]
fn launch_all(app: AppHandle, state: State<AppState>) -> Result<Snapshot, String> {
    let (ids, stagger) = {
        let data = state.lock()?;
        (
            data.profiles.iter().map(|p| p.id.clone()).collect::<Vec<_>>(),
            data.stagger_ms,
        )
    };
    if ids.is_empty() {
        return Err("还没有窗口，先新建一个".into());
    }
    let total = ids.len();
    let gap = stagger.min(120);
    let mut joins = Vec::with_capacity(total);
    for (i, id) in ids.into_iter().enumerate() {
        let app2 = app.clone();
        let delay = (i as u64) * gap;
        let worker = std::thread::Builder::new()
            .name(format!("launch-{i}"))
            .spawn(move || {
                if delay > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                }
                launch_one(&app2, &id, i)
            })
            .map_err(|e| format!("无法并行启动窗口：{e}"))?;
        joins.push(worker);
    }
    let mut errors = Vec::new();
    for worker in joins {
        match worker.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => errors.push(e),
            Err(_) => errors.push("启动线程异常".into()),
        }
    }
    if errors.len() == total {
        return Err(errors.join("；"));
    }
    to_snapshot(&state)
}

#[tauri::command]
fn stop_all(state: State<AppState>) -> Result<Snapshot, String> {
    let ids = {
        let data = state.lock()?;
        data.profiles.iter().map(|p| p.id.clone()).collect::<Vec<_>>()
    };
    for id in ids {
        let dir = profile_dir(&state.profiles_root, &id);
        stop(&id, &dir)?;
    }
    to_snapshot(&state)
}

#[tauri::command]
fn reset_profile_session(state: State<AppState>, id: String) -> Result<Snapshot, String> {
    let dir = profile_dir(&state.profiles_root, &id);
    if running_info(&id, &dir).running {
        stop(&id, &dir)?;
    }
    reset_session_files(&dir)?;
    to_snapshot(&state)
}

#[tauri::command]
fn update_settings(state: State<AppState>, patch: SettingsPatch) -> Result<Snapshot, String> {
    let mut data = state.lock()?;
    if let Some(path) = patch.chrome_path {
        let trimmed = path.trim().to_string();
        data.chrome_path = if trimmed.is_empty() {
            None
        } else {
            resolve_chrome_path(Some(&trimmed))?;
            Some(trimmed)
        };
    }
    if let Some(url) = patch.start_url {
        data.start_url = validate_url(&url)?;
    }
    if let Some(w) = patch.window_width {
        data.window_width = w.clamp(800, 3840);
    }
    if let Some(h) = patch.window_height {
        data.window_height = h.clamp(600, 2160);
    }
    if let Some(s) = patch.stagger_ms {
        data.stagger_ms = s.clamp(0, 5000);
    }
    if let Some(flag) = patch.auto_login {
        data.auto_login = flag;
    }
    if let Some(mode) = patch.chrome_signin {
        let mode = mode.trim().to_lowercase();
        data.chrome_signin = if mode == "continue" {
            "continue".into()
        } else {
            "skip".into()
        };
    }
    state.save(&data)?;
    drop(data);
    to_snapshot(&state)
}

#[tauri::command]
fn open_profile_dir(state: State<AppState>, id: String) -> Result<(), String> {
    let exists = {
        let data = state.lock()?;
        data.profiles.iter().any(|p| p.id == id)
    };
    if !exists {
        return Err("找不到这个窗口配置".into());
    }
    let dir = profile_dir(&state.profiles_root, &id);
    open_in_explorer(&dir)
}

#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    let url = validate_url(&url)?;
    app.opener()
        .open_url(&url, None::<&str>)
        .map_err(|e| format!("无法打开链接：{e}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let (tx, rx) = std::sync::mpsc::channel();
            let state = AppState::load(app.handle(), tx).map_err(|e| {
                std::io::Error::new(std::io::ErrorKind::Other, e)
            })?;
            app.manage(state);
            crate::auto_login::spawn_worker(app.handle().clone(), rx);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            create_profile,
            create_profiles,
            update_profile,
            delete_profile,
            launch_profile,
            stop_profile,
            launch_all,
            stop_all,
            reset_profile_session,
            update_settings,
            open_profile_dir,
            open_external
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
