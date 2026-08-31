use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const BROWSER_NAMES: &[&str] = &[
    "chrome.exe",
    "chrome",
    "google chrome",
    "msedge.exe",
    "msedge",
    "microsoft edge",
    "chromium.exe",
    "chromium",
];

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn marker_for(id: &str) -> String {
    format!("--migoo-profile={id}")
}

pub fn profile_dir(root: &Path, id: &str) -> PathBuf {
    root.join(id)
}

/// Chrome on Windows accepts `/` in --user-data-dir; this avoids `\` being eaten as an escape.
pub fn chrome_fs_path(path: &Path) -> String {
    let mut s = path.to_string_lossy().into_owned();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    s.replace('\\', "/")
}

pub fn detect_chrome_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("CHROME_PATH") {
        let p = PathBuf::from(path);
        if is_browser_binary(&p) {
            return Some(p);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();

    #[cfg(windows)]
    {
        let pf = std::env::var_os("PROGRAMFILES").map(PathBuf::from);
        let pf86 = std::env::var_os("PROGRAMFILES(X86)").map(PathBuf::from);
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        for base in [pf, pf86, local].into_iter().flatten() {
            candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
            candidates.push(base.join(r"Google\Chrome Beta\Application\chrome.exe"));
            candidates.push(base.join(r"Chromium\Application\chrome.exe"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ));
        candidates.push(PathBuf::from(
            "/Applications/Google Chrome Beta.app/Contents/MacOS/Google Chrome Beta",
        ));
        candidates.push(PathBuf::from(
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ));
    }

    #[cfg(target_os = "linux")]
    {
        for p in [
            "/usr/bin/google-chrome-stable",
            "/usr/bin/google-chrome",
            "/usr/bin/chromium-browser",
            "/usr/bin/chromium",
            "/snap/bin/chromium",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }

    candidates.into_iter().find(|p| is_browser_binary(p))
}

pub fn resolve_chrome_path(override_path: Option<&str>) -> Result<PathBuf, String> {
    if let Some(raw) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if is_browser_binary(&p) {
            return Ok(p);
        }
        return Err(format!("指定的 Chrome 路径无效：{raw}"));
    }
    detect_chrome_path().ok_or_else(|| {
        "没有找到 Google Chrome。请安装 Chrome，或在设置里填写 chrome.exe 的完整路径。".into()
    })
}

pub fn is_browser_binary(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    BROWSER_NAMES.iter().any(|n| name == *n)
}

pub fn seed_profile(dir: &Path, name: &str, start_url: &str) -> Result<(), String> {
    fs::create_dir_all(dir.join("Default")).map_err(|e| format!("无法创建配置目录：{e}"))?;

    let first_run = dir.join("First Run");
    if !first_run.exists() {
        fs::write(&first_run, []).map_err(|e| format!("无法写入 First Run：{e}"))?;
    }

    let prefs = dir.join("Default").join("Preferences");
    if !prefs.exists() {
        upsert_local_state(dir, name)?;
        upsert_preferences(dir, name, start_url)?;
    }
    Ok(())
}

pub fn clear_stale_locks(dir: &Path, profile_id: &str) {
    if !matching_pids(profile_id, dir).is_empty() {
        return;
    }
    for name in [
        "lockfile",
        "SingletonLock",
        "SingletonSocket",
        "SingletonCookie",
        "DevToolsActivePort",
    ] {
        let _ = fs::remove_file(dir.join(name));
    }
}

fn upsert_local_state(dir: &Path, name: &str) -> Result<(), String> {
    let path = dir.join("Local State");
    let mut root = read_json(&path).unwrap_or_else(|| json!({}));
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "Local State 格式错误".to_string())?;
    let profile = obj.entry("profile").or_insert_with(|| json!({}));
    let profile_obj = profile
        .as_object_mut()
        .ok_or_else(|| "Local State profile 格式错误".to_string())?;
    let info = profile_obj
        .entry("info_cache")
        .or_insert_with(|| json!({}));
    let info_obj = info
        .as_object_mut()
        .ok_or_else(|| "Local State info_cache 格式错误".to_string())?;
    let default = info_obj
        .entry("Default")
        .or_insert_with(|| json!({}));
    let default_obj = default
        .as_object_mut()
        .ok_or_else(|| "Local State Default 格式错误".to_string())?;
    default_obj.insert("is_using_default_name".into(), json!(false));
    default_obj.insert("name".into(), json!(name));
    default_obj.insert("shortcut_name".into(), json!(name));
    profile_obj.insert("last_used".into(), json!("Default"));
    if !profile_obj.contains_key("last_active_profiles") {
        profile_obj.insert("last_active_profiles".into(), json!(["Default"]));
    }

    let browser = obj.entry("browser").or_insert_with(|| json!({}));
    if let Some(b) = browser.as_object_mut() {
        b.insert("check_default_browser".into(), json!(false));
        b.insert("has_seen_welcome_page".into(), json!(true));
    }

    write_json(&path, &root)
}

fn upsert_preferences(dir: &Path, name: &str, start_url: &str) -> Result<(), String> {
    let path = dir.join("Default").join("Preferences");
    let mut root = read_json(&path).unwrap_or_else(|| json!({}));
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "Preferences 格式错误".to_string())?;

    let profile = obj.entry("profile").or_insert_with(|| json!({}));
    if let Some(p) = profile.as_object_mut() {
        p.insert("name".into(), json!(name));
        p.insert("is_using_default_name".into(), json!(false));
        p.insert("exit_type".into(), json!("Normal"));
        p.insert("exited_cleanly".into(), json!(true));
    }

    let session = obj.entry("session").or_insert_with(|| json!({}));
    if let Some(s) = session.as_object_mut() {
        // 4 = open URLs from startup_urls
        s.insert("restore_on_startup".into(), json!(4));
        s.insert("startup_urls".into(), json!([start_url]));
    }

    let browser = obj.entry("browser").or_insert_with(|| json!({}));
    if let Some(b) = browser.as_object_mut() {
        b.insert("check_default_browser".into(), json!(false));
        b.insert("has_seen_welcome_page".into(), json!(true));
        b.insert("custom_chrome_frame".into(), json!(false));
    }

    let signin = obj.entry("signin").or_insert_with(|| json!({}));
    if let Some(s) = signin.as_object_mut() {
        s.insert("allowed".into(), json!(true));
    }

    write_json(&path, &root)
}

fn read_json(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(path, text).map_err(|e| format!("写入 {} 失败：{e}", path.display()))
}

pub struct LaunchSpec<'a> {
    pub chrome: &'a Path,
    pub user_data_dir: &'a Path,
    pub profile_id: &'a str,
    pub url: &'a str,
    pub width: u32,
    pub height: u32,
    pub position: (i32, i32),
}

pub fn launch(spec: LaunchSpec<'_>) -> Result<(), String> {
    if !spec.user_data_dir.exists() {
        fs::create_dir_all(spec.user_data_dir).map_err(|e| e.to_string())?;
    }
    clear_stale_locks(spec.user_data_dir, spec.profile_id);

    let marker = marker_for(spec.profile_id);
    let user_data = format!("--user-data-dir={}", chrome_fs_path(spec.user_data_dir));
    let window_size = format!("--window-size={},{}", spec.width, spec.height);
    let window_position = format!("--window-position={},{}", spec.position.0, spec.position.1);
    let args = vec![
        user_data,
        "--profile-directory=Default".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-popup-blocking".into(),
        "--hide-crash-restore-bubble".into(),
        "--disable-session-crashed-bubble".into(),
        "--disable-features=Translate,ChromeWhatsNew".into(),
        "--disable-blink-features=AutomationControlled".into(),
        "--remote-debugging-port=0".into(),
        "--remote-allow-origins=*".into(),
        "--new-window".into(),
        window_size,
        window_position,
        marker,
        spec.url.to_string(),
    ];

    #[cfg(windows)]
    {
        crate::win_launch::launch_chrome(spec.chrome, &args)
    }

    #[cfg(not(windows))]
    {
        spawn_unix(spec.chrome, &args)
    }
}

#[cfg(not(windows))]
fn map_launch_err(err: std::io::Error) -> String {
    let raw = err.to_string();
    if raw.contains("os error 5") || raw.contains("Access is denied") || raw.contains("拒绝访问") {
        return "Windows 拒绝启动 Chrome（进程权限/作业限制）。请再试一次；若仍失败，在设置里确认 chrome.exe 路径。".into();
    }
    format!("启动 Chrome 失败：{raw}")
}

#[cfg(not(windows))]
fn spawn_unix(chrome: &Path, args: &[String]) -> Result<(), String> {
    let mut cmd = Command::new(chrome);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(parent) = chrome.parent() {
        cmd.current_dir(parent);
    }
    cmd.spawn().map(|_| ()).map_err(map_launch_err)
}

pub struct RunningInfo {
    pub running: bool,
    pub pid_count: usize,
}

pub fn running_info(profile_id: &str, user_data_dir: &Path) -> RunningInfo {
    let pids = matching_pids(profile_id, user_data_dir);
    if !pids.is_empty() {
        return RunningInfo {
            running: true,
            pid_count: pids.len(),
        };
    }
    RunningInfo {
        running: lockfile_held(user_data_dir),
        pid_count: 0,
    }
}

pub fn stop(profile_id: &str, user_data_dir: &Path) -> Result<(), String> {
    let pids = matching_pids(profile_id, user_data_dir);
    if pids.is_empty() {
        return Ok(());
    }

    #[cfg(windows)]
    {
        for pid in &pids {
            let mut kill = Command::new("taskkill");
            kill.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            use std::os::windows::process::CommandExt;
            kill.creation_flags(CREATE_NO_WINDOW);
            let _ = kill.status();
        }
    }

    #[cfg(not(windows))]
    {
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_cmd(UpdateKind::Always),
        );
        for pid in &pids {
            if let Some(proc_) = sys.process(sysinfo::Pid::from_u32(*pid)) {
                let _ = proc_.kill();
            }
        }
    }

    // Chrome 释放 lockfile 需要一点时间
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(120));
        if !running_info(profile_id, user_data_dir).running {
            break;
        }
    }
    Ok(())
}

pub fn matching_pids(profile_id: &str, user_data_dir: &Path) -> Vec<u32> {
    let marker = marker_for(profile_id);
    let dir_display = user_data_dir.to_string_lossy();
    let dir_slash = dir_display.replace('\\', "/");
    let dir_back = dir_display.replace('/', "\\");

    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::OnlyIfNotSet),
    );

    let mut pids = Vec::new();
    for (pid, proc_) in sys.processes() {
        let name = proc_.name().to_string_lossy().to_lowercase();
        if name.contains("crash") || name.contains("update") {
            continue;
        }
        if !(name.contains("chrome") || name.contains("msedge") || name.contains("chromium")) {
            continue;
        }
        let joined = proc_
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        if joined.is_empty() {
            continue;
        }
        // 只杀浏览器主进程，子进程会随 /T 一起退出
        if joined.contains("--type=") {
            continue;
        }
        if joined.contains(&marker)
            || joined.contains(dir_display.as_ref())
            || joined.contains(&dir_slash)
            || joined.contains(&dir_back)
        {
            pids.push(pid.as_u32());
        }
    }
    pids
}

fn lockfile_held(user_data_dir: &Path) -> bool {
    let lockfile = user_data_dir.join("lockfile");
    let singleton = user_data_dir.join("SingletonLock");

    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        for path in [&lockfile, &singleton] {
            if !path.exists() {
                continue;
            }
            match OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(path)
            {
                Ok(_) => {}
                Err(_) => return true,
            }
        }
        false
    }

    #[cfg(not(windows))]
    {
        if singleton.exists() {
            if let Ok(target) = fs::read_link(&singleton) {
                let text = target.to_string_lossy();
                if let Some(pid_str) = text.rsplit('-').next() {
                    if let Ok(pid) = pid_str.parse::<u32>() {
                        let mut sys = System::new();
                        sys.refresh_processes(ProcessesToUpdate::All, true);
                        return sys.process(sysinfo::Pid::from_u32(pid)).is_some();
                    }
                }
            }
            return true;
        }
        false
    }
}

pub fn reset_session_files(dir: &Path) -> Result<(), String> {
    let default_dir = dir.join("Default");
    if !default_dir.exists() {
        return Ok(());
    }
    let files = [
        "Cookies",
        "Cookies-journal",
        "Login Data",
        "Login Data-journal",
        "Web Data",
        "Web Data-journal",
        "History",
        "History-journal",
        "Network Action Predictor",
        "Network Action Predictor-journal",
        "Preferences.bak",
    ];
    for name in files {
        let p = default_dir.join(name);
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
        let network = default_dir.join("Network").join(name);
        if network.exists() {
            let _ = fs::remove_file(&network);
        }
    }
    for folder in ["Local Storage", "Session Storage", "IndexedDB", "Sessions", "Service Worker"] {
        let p = default_dir.join(folder);
        if p.exists() {
            let _ = fs::remove_dir_all(&p);
        }
    }
    let network_cookies = default_dir.join("Network").join("Cookies");
    if network_cookies.exists() {
        let _ = fs::remove_file(&network_cookies);
    }
    Ok(())
}

pub fn remove_dir_retry(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let mut last = None;
    for i in 0..6 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(180 * (i + 1)));
            }
        }
    }
    Err(format!(
        "无法删除配置目录（可能仍被 Chrome 占用）：{}",
        last.unwrap()
    ))
}

pub fn parse_devtools_active_port(text: &str) -> Option<(u16, String)> {
    let mut lines = text.lines();
    let port = lines.next()?.trim().parse::<u16>().ok()?;
    let path = lines.next()?.trim();
    if port == 0 {
        return None;
    }
    let url = if path.starts_with("ws://") || path.starts_with("wss://") {
        path.to_string()
    } else if path.starts_with('/') {
        format!("ws://127.0.0.1:{port}{path}")
    } else {
        return None;
    };
    Some((port, url))
}

fn debug_port_open(port: u16) -> bool {
    TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(250),
    )
    .is_ok()
}

fn http_json_version_ws(port: u16) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    )
    .ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf).ok()?;
    let body = buf.split("\r\n\r\n").nth(1)?;
    let v: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    v.get("webSocketDebuggerUrl")
        .and_then(|x| x.as_str())
        .map(|s| s.replace("0.0.0.0", "127.0.0.1"))
}

pub fn wait_for_devtools(dir: &Path, timeout: Duration) -> Result<(u16, String), String> {
    let path = dir.join("DevToolsActivePort");
    let start = Instant::now();
    let mut last = "尚未生成 DevToolsActivePort".to_string();
    while start.elapsed() < timeout {
        if let Ok(text) = fs::read_to_string(&path) {
            if let Some((port, url)) = parse_devtools_active_port(&text) {
                if debug_port_open(port) {
                    if let Some(http_url) = http_json_version_ws(port) {
                        return Ok((port, http_url));
                    }
                    return Ok((port, url));
                }
                last = format!("调试端口 {port} 还没打开");
            } else {
                last = "DevToolsActivePort 格式无法识别".into();
            }
        }
        std::thread::sleep(Duration::from_millis(160));
    }
    Err(format!("Chrome 调试端口未就绪：{last}"))
}

pub fn open_in_explorer(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;

    #[cfg(windows)]
    {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败：{e}"))
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败：{e}"))
    }

    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开目录失败：{e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_devtools_file() {
        let text = "54421\n/devtools/browser/abc-def\n";
        let (port, url) = parse_devtools_active_port(text).unwrap();
        assert_eq!(port, 54421);
        assert_eq!(url, "ws://127.0.0.1:54421/devtools/browser/abc-def");
    }
}
