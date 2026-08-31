//! Launch Chrome outside Tauri's job/elevation so Windows does not return
//! ERROR_ACCESS_DENIED (os error 5).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

const SW_SHOWNORMAL: i32 = 1;
const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
const TOKEN_ADJUST_SESSIONID: u32 = 0x0100;
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SECURITY_IMPERSONATION: i32 = 2;
const TOKEN_PRIMARY: i32 = 1;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x00000400;
const STARTF_USESHOWWINDOW: u32 = 0x00000001;

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: *mut core::ffi::c_void,
    h_std_output: *mut core::ffi::c_void,
    h_std_error: *mut core::ffi::c_void,
}

#[repr(C)]
struct ProcessInformation {
    h_process: *mut core::ffi::c_void,
    h_thread: *mut core::ffi::c_void,
    dw_process_id: u32,
    dw_thread_id: u32,
}

#[link(name = "user32")]
extern "system" {
    fn GetShellWindow() -> *mut core::ffi::c_void;
    fn GetWindowThreadProcessId(hwnd: *mut core::ffi::c_void, pid: *mut u32) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    fn GetLastError() -> u32;
    fn CreateProcessW(
        app: *const u16,
        cmd: *mut u16,
        proc_attr: *mut core::ffi::c_void,
        thread_attr: *mut core::ffi::c_void,
        inherit: i32,
        flags: u32,
        env: *mut core::ffi::c_void,
        dir: *const u16,
        si: *mut StartupInfoW,
        pi: *mut ProcessInformation,
    ) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(
        process: *mut core::ffi::c_void,
        access: u32,
        token: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn DuplicateTokenEx(
        existing: *mut core::ffi::c_void,
        access: u32,
        attr: *mut core::ffi::c_void,
        impersonation: i32,
        token_type: i32,
        new_token: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn CreateProcessWithTokenW(
        token: *mut core::ffi::c_void,
        logon_flags: u32,
        app: *const u16,
        cmd: *mut u16,
        flags: u32,
        env: *mut core::ffi::c_void,
        dir: *const u16,
        si: *mut StartupInfoW,
        pi: *mut ProcessInformation,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut core::ffi::c_void,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> *mut core::ffi::c_void;
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Windows CommandLineToArgvW / CreateProcess quoting.
/// Trailing `\` before `"` must be doubled or the quote is eaten.
fn quote_arg(s: &str) -> String {
    if s.is_empty() {
        return "\"\"".into();
    }
    let needs_quotes = s.bytes().any(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'"'));
    if !needs_quotes {
        return s.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0usize;
    for c in s.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            out.push_str(&"\\".repeat(slashes * 2 + 1));
            out.push('"');
        } else {
            out.push_str(&"\\".repeat(slashes));
            out.push(c);
        }
        slashes = 0;
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

fn command_line(chrome: &Path, args: &[String]) -> String {
    let mut line = quote_arg(&chrome.to_string_lossy());
    for a in args {
        line.push(' ');
        line.push_str(&quote_arg(a));
    }
    line
}

fn last_err() -> u32 {
    unsafe { GetLastError() }
}

fn err_text(code: u32) -> String {
    match code {
        5 => "拒绝访问 (os error 5)。多半是进程作业限制，已改用资源管理器令牌启动。".into(),
        2 => "找不到 chrome.exe".into(),
        740 => "需要降低权限后再启动 Chrome（不要用管理员运行本应用）".into(),
        _ => format!("Windows 错误 {code}"),
    }
}

fn close(h: *mut core::ffi::c_void) {
    if !h.is_null() {
        unsafe { CloseHandle(h) };
    }
}

fn empty_si() -> StartupInfoW {
    StartupInfoW {
        cb: std::mem::size_of::<StartupInfoW>() as u32,
        lp_reserved: null_mut(),
        lp_desktop: null_mut(),
        lp_title: null_mut(),
        dw_x: 0,
        dw_y: 0,
        dw_x_size: 0,
        dw_y_size: 0,
        dw_x_count_chars: 0,
        dw_y_count_chars: 0,
        dw_fill_attribute: 0,
        dw_flags: STARTF_USESHOWWINDOW,
        w_show_window: SW_SHOWNORMAL as u16,
        cb_reserved2: 0,
        lp_reserved2: null_mut(),
        h_std_input: null_mut(),
        h_std_output: null_mut(),
        h_std_error: null_mut(),
    }
}

fn spawn_with_token(chrome: &Path, args: &[String]) -> Result<(), String> {
    unsafe {
        let hwnd = GetShellWindow();
        if hwnd.is_null() {
            return Err("没有桌面资源管理器进程".into());
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return Err("无法解析 explorer.exe".into());
        }
        let process = OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if process.is_null() {
            return Err(format!("无法打开 explorer.exe：{}", err_text(last_err())));
        }
        let mut token = null_mut();
        let opened = OpenProcessToken(process, TOKEN_DUPLICATE, &mut token);
        close(process);
        if opened == 0 || token.is_null() {
            return Err(format!("无法读取 explorer 令牌：{}", err_text(last_err())));
        }
        let mut primary = null_mut();
        let access = TOKEN_DUPLICATE
            | TOKEN_QUERY
            | TOKEN_ASSIGN_PRIMARY
            | TOKEN_ADJUST_DEFAULT
            | TOKEN_ADJUST_SESSIONID;
        let dup = DuplicateTokenEx(
            token,
            access,
            null_mut(),
            SECURITY_IMPERSONATION,
            TOKEN_PRIMARY,
            &mut primary,
        );
        close(token);
        if dup == 0 || primary.is_null() {
            return Err(format!("无法复制 explorer 令牌：{}", err_text(last_err())));
        }

        let mut cmd = wide(command_line(chrome, args));
        let app = wide(chrome);
        let mut si = empty_si();
        let mut pi = ProcessInformation {
            h_process: null_mut(),
            h_thread: null_mut(),
            dw_process_id: 0,
            dw_thread_id: 0,
        };
        let ok = CreateProcessWithTokenW(
            primary,
            0,
            app.as_ptr(),
            cmd.as_mut_ptr(),
            CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_PROCESS_GROUP,
            null_mut(),
            null(),
            &mut si,
            &mut pi,
        );
        close(primary);
        if ok == 0 {
            return Err(format!(
                "CreateProcessWithTokenW 失败：{}",
                err_text(last_err())
            ));
        }
        close(pi.h_thread);
        close(pi.h_process);
        Ok(())
    }
}

fn spawn_direct(chrome: &Path, args: &[String]) -> Result<(), String> {
    unsafe {
        let mut cmd = wide(command_line(chrome, args));
        let app = wide(chrome);
        let mut si = empty_si();
        let mut pi = ProcessInformation {
            h_process: null_mut(),
            h_thread: null_mut(),
            dw_process_id: 0,
            dw_thread_id: 0,
        };
        let ok = CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            null_mut(),
            null_mut(),
            0,
            CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
            null_mut(),
            null(),
            &mut si,
            &mut pi,
        );
        if ok == 0 {
            return Err(format!("CreateProcessW 失败：{}", err_text(last_err())));
        }
        close(pi.h_thread);
        close(pi.h_process);
        Ok(())
    }
}

fn spawn_shell_execute(chrome: &Path, args: &[String]) -> Result<(), String> {
    let file = wide(chrome);
    let op = wide("open");
    let params = wide(args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
    let dir = chrome
        .parent()
        .map(|p| wide(p))
        .unwrap_or_else(|| wide(""));
    let rc = unsafe {
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            if dir.len() > 1 {
                dir.as_ptr()
            } else {
                null()
            },
            SW_SHOWNORMAL,
        )
    } as usize;
    if rc <= 32 {
        return Err(format!("ShellExecuteW 失败：{}", err_text(rc as u32)));
    }
    Ok(())
}

pub fn launch_chrome(chrome: &Path, args: &[String]) -> Result<(), String> {
    let mut errors = Vec::new();

    match spawn_with_token(chrome, args) {
        Ok(()) => return Ok(()),
        Err(e) => errors.push(format!("explorer令牌: {e}")),
    }
    match spawn_shell_execute(chrome, args) {
        Ok(()) => return Ok(()),
        Err(e) => errors.push(format!("ShellExecute: {e}")),
    }
    match spawn_direct(chrome, args) {
        Ok(()) => return Ok(()),
        Err(e) => errors.push(format!("CreateProcess: {e}")),
    }

    Err(format!(
        "启动 Chrome 失败：{}",
        errors.join(" | ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn explorer_token_launch() {
        let chrome = PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe");
        assert!(chrome.is_file());
        let dir = std::env::temp_dir().join("migoo-win-launch-test");
        std::fs::create_dir_all(&dir).unwrap();
        let result = launch_chrome(
            &chrome,
            &[
                format!("--user-data-dir={}", crate::chrome::chrome_fs_path(&dir)),
                "--no-first-run".into(),
                "--no-default-browser-check".into(),
                "--new-window".into(),
                "https://migoo.ai/".into(),
            ],
        );
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn quotes_program_files_and_keeps_user_data_dir() {
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        let dir = "--user-data-dir=C:/Users/null/AppData/Roaming/com.migoo.chrome/chrome-profiles/abc";
        let line = command_line(Path::new(chrome), &[dir.into()]);
        assert!(line.starts_with('\"'), "{line}");
        assert!(line.contains(r"Program Files"), "{line}");
        assert!(line.contains("--user-data-dir=C:/Users/null/"), "{line}");
        assert!(!line.contains(r"--user-data-dir=C:\Users"), "{line}");
    }
}
