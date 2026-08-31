//! Click Chrome's native "Sign in to Chrome?" bubble (以 xxx 身份继续 / 不登录的情况下使用).

use std::ffi::c_void;
use std::time::Duration;

use uiautomation::types::{ControlType, Handle};
use uiautomation::{UIAutomation, UIElement};

const CONTINUE_HINTS: &[&str] = &["身份继续", "continue as", "继续以"];
const SKIP_HINTS: &[&str] = &[
    "不登录的情况下使用",
    "不登录即可使用",
    "不登录",
    "without an account",
    "without signing",
    "use chrome without",
    "不用账号",
];
const BUBBLE_HINTS: &[&str] = &[
    "登录 chrome",
    "sign in to chrome",
    "signin to chrome",
    "要登录 chrome",
];

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(cb: extern "system" fn(*mut c_void, isize) -> i32, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn SendInput(n: u32, inputs: *mut Input, size: i32) -> u32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    ty: u32,
    union: InputUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    ki: KeyBdInput,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeyBdInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra: usize,
}

const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const VK_ESCAPE: u16 = 0x1B;

struct EnumState {
    pids: Vec<u32>,
    hwnds: Vec<isize>,
}

extern "system" fn enum_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let state = &mut *(lparam as *mut EnumState);
        if state.pids.contains(&pid) {
            state.hwnds.push(hwnd as isize);
        }
        1
    }
}

fn chrome_hwnds(pids: &[u32]) -> Vec<isize> {
    let mut state = EnumState {
        pids: pids.to_vec(),
        hwnds: Vec::new(),
    };
    unsafe {
        EnumWindows(enum_cb, &mut state as *mut EnumState as isize);
    }
    state.hwnds
}

fn is_clickable(el: &UIElement) -> bool {
    matches!(
        el.get_control_type().unwrap_or(ControlType::Custom),
        ControlType::Button
            | ControlType::Hyperlink
            | ControlType::ListItem
            | ControlType::MenuItem
            | ControlType::Pane
            | ControlType::Text
    )
}

fn name_of(el: &UIElement) -> String {
    el.get_name().unwrap_or_default().to_lowercase()
}

fn try_click(el: &UIElement) -> Result<(), String> {
    let _ = el.set_focus();
    el.click().map_err(|e| e.to_string())
}

fn find_and_click(auto: &UIAutomation, root: &UIElement, hints: &[String], buttons_only: bool) -> bool {
    let wanted = hints.to_vec();
    let matcher = auto.create_matcher().from_ref(root).timeout(220).filter_fn(Box::new(
        move |e: &UIElement| {
            let name = name_of(e);
            if !wanted.iter().any(|h| name.contains(h)) {
                return Ok(false);
            }
            if buttons_only {
                return Ok(matches!(
                    e.get_control_type().unwrap_or(ControlType::Custom),
                    ControlType::Button | ControlType::Hyperlink | ControlType::ListItem
                ));
            }
            Ok(is_clickable(e))
        },
    ));
    if let Ok(el) = matcher.find_first() {
        if try_click(&el).is_ok() {
            return true;
        }
    }
    false
}

fn try_uia(pids: &[u32], continue_as: bool) -> bool {
    let auto = match UIAutomation::new() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let hints: Vec<String> = if continue_as {
        CONTINUE_HINTS
    } else {
        SKIP_HINTS
    }
    .iter()
    .map(|s| s.to_lowercase())
    .collect();

    for hwnd in chrome_hwnds(pids) {
        let root = match auto.element_from_handle(Handle::from(hwnd)) {
            Ok(el) => el,
            Err(_) => continue,
        };
        if find_and_click(&auto, &root, &hints, true) {
            return true;
        }
        if find_and_click(&auto, &root, &hints, false) {
            return true;
        }
    }
    false
}

fn send_escape(pids: &[u32]) -> bool {
    let hwnds = chrome_hwnds(pids);
    if hwnds.is_empty() {
        return false;
    }
    unsafe {
        SetForegroundWindow(hwnds[0] as *mut c_void);
    }
    std::thread::sleep(Duration::from_millis(80));
    unsafe {
        let mut down = Input {
            ty: INPUT_KEYBOARD,
            union: InputUnion {
                ki: KeyBdInput {
                    vk: VK_ESCAPE,
                    scan: 0,
                    flags: 0,
                    time: 0,
                    extra: 0,
                },
            },
        };
        let mut up = down;
        up.union.ki.flags = KEYEVENTF_KEYUP;
        SendInput(1, &mut down, std::mem::size_of::<Input>() as i32);
        SendInput(1, &mut up, std::mem::size_of::<Input>() as i32);
    }
    true
}

pub fn prompt_visible(pids: &[u32]) -> bool {
    if pids.is_empty() {
        return false;
    }
    let auto = match UIAutomation::new() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let mut hints: Vec<String> = BUBBLE_HINTS
        .iter()
        .chain(SKIP_HINTS.iter())
        .chain(CONTINUE_HINTS.iter())
        .map(|s| s.to_lowercase())
        .collect();
    hints.sort();
    hints.dedup();
    for hwnd in chrome_hwnds(pids) {
        let root = match auto.element_from_handle(Handle::from(hwnd)) {
            Ok(el) => el,
            Err(_) => continue,
        };
        let wanted = hints.clone();
        let matcher = auto.create_matcher().from_ref(&root).timeout(180).filter_fn(
            Box::new(move |e: &UIElement| {
                let name = name_of(e);
                Ok(wanted.iter().any(|h| name.contains(h)))
            }),
        );
        if matcher.find_first().is_ok() {
            return true;
        }
    }
    false
}

/// Click "Continue as xxx" or "Use without signing in" on the Chrome bubble.
pub fn handle_prompt(pids: &[u32], continue_as: bool) -> bool {
    if pids.is_empty() {
        return false;
    }
    try_uia(pids, continue_as)
}

/// Keep clicking / Esc until the bubble is gone or time runs out.
pub fn dismiss_until_gone(pids: &[u32], continue_as: bool, timeout: Duration) -> bool {
    if pids.is_empty() {
        return false;
    }
    let start = std::time::Instant::now();
    let mut clicked = false;
    while start.elapsed() < timeout {
        if handle_prompt(pids, continue_as) {
            clicked = true;
            std::thread::sleep(Duration::from_millis(350));
            continue;
        }
        if !prompt_visible(pids) {
            return true;
        }
        if !continue_as {
            send_escape(pids);
            clicked = true;
            std::thread::sleep(Duration::from_millis(250));
        } else {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    clicked && !prompt_visible(pids)
}

/// Click a control whose accessible name contains `needle` (e.g. the Google account email).
pub fn click_name_contains(pids: &[u32], needle: &str) -> bool {
    let needle = needle.trim();
    if pids.is_empty() || needle.is_empty() {
        return false;
    }
    let auto = match UIAutomation::new() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let want = needle.to_lowercase();
    for hwnd in chrome_hwnds(pids) {
        let root = match auto.element_from_handle(Handle::from(hwnd)) {
            Ok(el) => el,
            Err(_) => continue,
        };
        let wanted = want.clone();
        let matcher = auto.create_matcher().from_ref(&root).timeout(250).filter_fn(
            Box::new(move |e: &UIElement| {
                let name = name_of(e);
                if !name.contains(&wanted) {
                    return Ok(false);
                }
                Ok(matches!(
                    e.get_control_type().unwrap_or(ControlType::Custom),
                    ControlType::Button | ControlType::Hyperlink | ControlType::ListItem
                ))
            }),
        );
        if let Ok(el) = matcher.find_first() {
            if try_click(&el).is_ok() {
                return true;
            }
        }
    }
    false
}
