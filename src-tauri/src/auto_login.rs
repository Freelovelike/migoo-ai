//! Drive Google OAuth on migoo.ai through Chrome DevTools.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::cdp::Cdp;
use crate::chrome;
use crate::AppState;

#[derive(Debug, Clone)]
pub struct LoginJob {
    pub profile_id: String,
    pub user_data_dir: PathBuf,
    pub email: String,
    pub password: String,
    pub recovery_email: String,
    /// true = 以该账号登录 Chrome；false = 不登录的情况下使用
    pub chrome_signin_continue: bool,
}

#[derive(Debug)]
pub enum LoginOutcome {
    LoggedIn,
    NeedsManual(String),
}

fn apply_login_outcome(app: &AppHandle, job: &LoginJob, outcome: std::thread::Result<Result<LoginOutcome, String>>) {
    match outcome {
        Ok(Ok(LoginOutcome::LoggedIn)) => {
            set_status(app, &job.profile_id, "ok", "已自动登录");
        }
        Ok(Ok(LoginOutcome::NeedsManual(msg))) => {
            set_status(app, &job.profile_id, "needsManual", &msg);
        }
        Ok(Err(err)) => {
            set_status(app, &job.profile_id, "failed", &err);
        }
        Err(_) => {
            set_status(
                app,
                &job.profile_id,
                "failed",
                "自动登录线程异常，请在 Chrome 里手动登录",
            );
        }
    }
}

pub fn spawn_worker(app: AppHandle, rx: Receiver<LoginJob>) {
    thread::Builder::new()
        .name("migoo-auto-login".into())
        .spawn(move || {
            while let Ok(job) = rx.recv() {
                let app2 = app.clone();
                let tag: String = job.profile_id.chars().take(8).collect();
                let _ = thread::Builder::new()
                    .name(format!("login-{tag}"))
                    .spawn(move || {
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            run_auto_login(&app2, &job)
                        }));
                        apply_login_outcome(&app2, &job, outcome);
                    });
            }
        })
        .expect("无法启动自动登录线程");
}

pub fn set_status(app: &AppHandle, id: &str, status: &str, message: &str) {
    if let Some(state) = app.try_state::<AppState>() {
        state.set_login_status(id, status, message);
    }
}

fn run_auto_login(app: &AppHandle, job: &LoginJob) -> Result<LoginOutcome, String> {
    let (_port, ws_url) =
        chrome::wait_for_devtools(&job.user_data_dir, Duration::from_secs(22))?;
    let mut cdp = Cdp::connect(&ws_url, Duration::from_secs(8))?;
    let _ = cdp.call("Target.setDiscoverTargets", json!({ "discover": true }), None);

    let start = Instant::now();
    let mut last_kind = String::new();
    let mut same_kind_ticks = 0u32;
    let mut email_filled = false;
    let mut password_filled = false;
    let mut recovery_filled = false;
    let mut clicked_google = false;
    let mut account_picked_at: Option<Instant> = None;
    let mut allow_clicked_at: Option<Instant> = None;

    let email_fields = ["#identifierId", "input[type=email]", "input[name=identifier]"];
    let password_fields = ["input[name=Passwd]", "input[type=password]"];
    let recovery_fields = [
        "input[name=knowledgePreregisteredEmailResponse]",
        "input[type=email]",
        "input[type=text]",
    ];

    while start.elapsed() < Duration::from_secs(80) {
        let (target_id, _url) = match cdp.pick_page() {
            Ok(v) => v,
            Err(_) => {
                thread::sleep(Duration::from_millis(400));
                continue;
            }
        };
        let session = cdp.ensure_session(&target_id)?;
        let _ = cdp.hide_webdriver(&session);
        let _ = cdp.bring_front(&session, &target_id);

        let probe = match cdp.evaluate(&session, PROBE_JS) {
            Ok(v) => v,
            Err(_) => {
                thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        let kind = probe
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();

        if kind == last_kind {
            same_kind_ticks += 1;
        } else {
            same_kind_ticks = 0;
            last_kind = kind.clone();
        }

        match kind.as_str() {
            "migoo_app" => {
                set_status(
                    app,
                    &job.profile_id,
                    "loggingIn",
                    "正在关掉「登录 Chrome？」弹窗…",
                );
                dismiss_chrome_signin_bubble(job, Duration::from_secs(8));
                return Ok(LoginOutcome::LoggedIn);
            }
            "chrome_signin" => {
                let msg = if job.chrome_signin_continue {
                    "正在以该账号登录 Chrome…"
                } else {
                    "正在选择「不登录的情况下使用」…"
                };
                set_status(app, &job.profile_id, "loggingIn", msg);
                let _ = click_chrome_signin_dom(&mut cdp, &session, job.chrome_signin_continue);
                dismiss_chrome_signin_bubble(job, Duration::from_secs(2));
            }
            "migoo_login" => {
                if !clicked_google || same_kind_ticks % 5 == 0 {
                    set_status(app, &job.profile_id, "loggingIn", "正在点击 Continue with Google…");
                    let _ = click_google_button(&mut cdp, &session);
                    clicked_google = true;
                }
            }
            "google_chooser" => {
                set_status(
                    app,
                    &job.profile_id,
                    "loggingIn",
                    "正在选择账号…",
                );
                let recently_picked = account_picked_at
                    .map(|t| t.elapsed() < Duration::from_secs(4))
                    .unwrap_or(false);
                if !recently_picked {
                    let clicked = click_account(&mut cdp, &session, &job.email).unwrap_or(false);
                    let native = handle_account_native(job);
                    if clicked || native {
                        account_picked_at = Some(Instant::now());
                        thread::sleep(Duration::from_millis(900));
                    } else if same_kind_ticks >= 8 {
                        let _ = click_labeled(&mut cdp, &session, &[
                            "use another account",
                            "使用其他账号",
                            "使用其他帐户",
                            "add account",
                            "添加账号",
                        ]);
                    }
                }
            }
            "google_email" => {
                if !email_filled || same_kind_ticks == 2 {
                    set_status(app, &job.profile_id, "loggingIn", "正在填写邮箱…");
                    if fill_field(&mut cdp, &session, &email_fields, &job.email).unwrap_or(false) {
                        email_filled = true;
                        thread::sleep(Duration::from_millis(600));
                    }
                }
                if email_filled {
                    set_status(app, &job.profile_id, "loggingIn", "正在点下一步…");
                    submit_google_next(&mut cdp, &session, &email_fields);
                }
            }
            "google_password" => {
                if !password_filled || same_kind_ticks == 2 {
                    set_status(app, &job.profile_id, "loggingIn", "正在填写密码…");
                    if fill_field(&mut cdp, &session, &password_fields, &job.password).unwrap_or(false)
                    {
                        password_filled = true;
                        thread::sleep(Duration::from_millis(600));
                    }
                }
                if password_filled {
                    set_status(app, &job.profile_id, "loggingIn", "正在提交密码…");
                    submit_google_next(&mut cdp, &session, &password_fields);
                }
            }
            "google_recovery" => {
                if job.recovery_email.trim().is_empty() {
                    return Ok(LoginOutcome::NeedsManual(
                        "Google 要求辅助邮箱，请在窗口里填写".into(),
                    ));
                }
                if !recovery_filled || same_kind_ticks == 2 {
                    if fill_field(&mut cdp, &session, &recovery_fields, &job.recovery_email)
                        .unwrap_or(false)
                    {
                        recovery_filled = true;
                        thread::sleep(Duration::from_millis(600));
                    }
                }
                if recovery_filled {
                    submit_google_next(&mut cdp, &session, &recovery_fields);
                }
            }
            "google_speedbump" => {
                set_status(
                    app,
                    &job.profile_id,
                    "loggingIn",
                    "正在把条款滑到底部…",
                );
                scroll_terms_everywhere(&mut cdp, &session);
                thread::sleep(Duration::from_millis(350));
                let _ = click_terms_checkboxes(&mut cdp, &session);
                set_status(app, &job.profile_id, "loggingIn", "正在点击「我了解」…");
                let clicked = click_labeled_enabled(&mut cdp, &session, ACK_LABELS)
                    .unwrap_or(false);
                if !clicked && same_kind_ticks >= 2 {
                    let _ = click_labeled(&mut cdp, &session, ACK_LABELS);
                    let _ = click_next_button(&mut cdp, &session);
                    let _ = cdp.press_enter(&session);
                }
            }
            "google_consent" | "google_continue" => {
                let recently_allowed = allow_clicked_at
                    .map(|t| t.elapsed() < Duration::from_secs(4))
                    .unwrap_or(false);
                if recently_allowed {
                    // wait for redirect
                } else if same_kind_ticks == 0 {
                    thread::sleep(Duration::from_millis(400));
                } else {
                    set_status(
                        app,
                        &job.profile_id,
                        "loggingIn",
                        "正在全选授权范围…",
                    );
                    let _ = click_select_all(&mut cdp, &session);
                    for _ in 0..10 {
                        if !click_unchecked_consent_box(&mut cdp, &session).unwrap_or(false) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(140));
                    }
                    set_status(app, &job.profile_id, "loggingIn", "正在滑到 Continue…");
                    scroll_terms_to_bottom(&mut cdp, &session);
                    let _ = cdp.evaluate(&session, SCROLL_CONTINUE_INTO_VIEW_JS);
                    thread::sleep(Duration::from_millis(400));
                    set_status(app, &job.profile_id, "loggingIn", "正在点 Continue…");
                    if click_allow_button(&mut cdp, &session).unwrap_or(false) {
                        allow_clicked_at = Some(Instant::now());
                        thread::sleep(Duration::from_millis(800));
                    }
                }
            }
            "google_insecure_browser" => {
                let _ = click_labeled(&mut cdp, &session, &[
                    "try another way",
                    "try again",
                    "next",
                    "其他方式",
                    "试试其他方法",
                    "下一步",
                ]);
                if same_kind_ticks >= 6 {
                    return Ok(LoginOutcome::NeedsManual(
                        "Google 提示浏览器不安全，请在窗口里手动继续".into(),
                    ));
                }
            }
            "captcha" => {
                return Ok(LoginOutcome::NeedsManual(
                    "出现验证码，请在 Chrome 窗口里完成".into(),
                ));
            }
            "totp" | "phone" => {
                return Ok(LoginOutcome::NeedsManual(
                    "需要两步验证，请在 Chrome 窗口里完成".into(),
                ));
            }
            "unknown" | "google_other" => {
                if same_kind_ticks >= 2 {
                    submit_google_next(&mut cdp, &session, &email_fields);
                }
                if same_kind_ticks >= 10 {
                    return Ok(LoginOutcome::NeedsManual(
                        "停在未识别的登录页，请在 Chrome 里继续".into(),
                    ));
                }
            }
            _ => {}
        }

        if matches!(
            kind.as_str(),
            "chrome_signin"
                | "google_consent"
                | "google_continue"
                | "google_other"
                | "google_speedbump"
        ) {
            if handle_chrome_signin_native(job) {
                set_status(
                    app,
                    &job.profile_id,
                    "loggingIn",
                    if job.chrome_signin_continue {
                        "已点「以该账号继续」"
                    } else {
                        "已点「不登录的情况下使用」"
                    },
                );
            }
        }

        if same_kind_ticks > 14 {
            return Ok(LoginOutcome::NeedsManual(
                "自动登录没有推进，请在 Chrome 里继续".into(),
            ));
        }

        thread::sleep(Duration::from_millis(850));
    }

    Ok(LoginOutcome::NeedsManual(
        "自动登录超时，请在 Chrome 里继续".into(),
    ))
}

fn click_account(cdp: &mut Cdp, session: &str, email: &str) -> Result<bool, String> {
    let expr = format!(
        r#"
(() => {{
  const want = {email};
  const page = String(document.body && document.body.innerText || '').toLowerCase();
  if (page.includes('google will allow') || page.includes('access this info') || page.includes('将允许') || page.includes('访问此信息') || page.includes('访问以下信息')) {{
    return {{ ok: false }};
  }}
  const visible = (el) => {{
    if (!el) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) return false;
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return false;
    return true;
  }};
  const hits = [];
  const walk = (root) => {{
    if (!root || !root.querySelectorAll) return;
    for (const el of root.querySelectorAll('*')) {{
      const id = (el.getAttribute('data-identifier') || el.getAttribute('data-email') || el.getAttribute('data-id') || '').toLowerCase();
      const t = (el.innerText || el.getAttribute('aria-label') || el.getAttribute('title') || '').toLowerCase();
      if (!(id.includes(want) || t.includes(want))) {{
        if (el.shadowRoot) walk(el.shadowRoot);
        continue;
      }}
      if (!visible(el)) {{
        if (el.shadowRoot) walk(el.shadowRoot);
        continue;
      }}
      const clickable = el.closest('[data-identifier], [data-email], [role="link"], [role="button"], li, a, button, div[jsname]') || el;
      const r = clickable.getBoundingClientRect();
      const area = r.width * r.height;
      let score = 10;
      if (id === want) score += 80;
      if (id.includes(want)) score += 40;
      if (t.includes(want)) score += 20;
      if (area > 40000) score -= 20;
      if (r.height > 24 && r.height < 140) score += 15;
      hits.push({{ score, area, x: r.x + r.width / 2, y: r.y + r.height / 2 }});
      if (el.shadowRoot) walk(el.shadowRoot);
    }}
  }};
  walk(document);
  hits.sort((a, b) => b.score - a.score || a.area - b.area);
  if (hits.length) return {{ ok: true, x: hits[0].x, y: hits[0].y }};
  const first = document.querySelector('[data-identifier], [data-email]');
  if (first && visible(first)) {{
    const r = first.getBoundingClientRect();
    return {{ ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 }};
  }}
  return {{ ok: false }};
}})()
"#,
        email = serde_json::to_string(&email.to_lowercase()).unwrap_or_else(|_| "\"\"".into())
    );
    click_by_eval(cdp, session, &expr)
}

fn handle_account_native(job: &LoginJob) -> bool {
    #[cfg(windows)]
    {
        let pids = chrome::matching_pids(&job.profile_id, &job.user_data_dir);
        crate::win_signin::click_name_contains(&pids, &job.email)
    }
    #[cfg(not(windows))]
    {
        let _ = job;
        false
    }
}

fn fill_field(cdp: &mut Cdp, session: &str, selectors: &[&str], value: &str) -> Result<bool, String> {
    let focus_js = format!(
        r#"
(() => {{
  const selectors = {selectors};
  let el = null;
  for (const s of selectors) {{
    el = document.querySelector(s);
    if (el) break;
  }}
  if (!el) return false;
  el.removeAttribute('readonly');
  el.disabled = false;
  el.focus();
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  if (setter) setter.call(el, '');
  else el.value = '';
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.focus();
  if (typeof el.select === 'function') el.select();
  return true;
}})()
"#,
        selectors = serde_json::to_string(selectors).unwrap_or_else(|_| "[]".into())
    );
    if !cdp.evaluate(session, &focus_js)?.as_bool().unwrap_or(false) {
        return Ok(false);
    }
    thread::sleep(Duration::from_millis(80));
    cdp.insert_text(session, value)?;
    thread::sleep(Duration::from_millis(60));

    let verify_js = format!(
        r#"
(() => {{
  const selectors = {selectors};
  const want = {value};
  for (const s of selectors) {{
    const el = document.querySelector(s);
    if (el && String(el.value || '') === want) return true;
  }}
  return false;
}})()
"#,
        selectors = serde_json::to_string(selectors).unwrap_or_else(|_| "[]".into()),
        value = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
    );
    if !cdp.evaluate(session, &verify_js)?.as_bool().unwrap_or(false) {
        let fallback = format!(
            r#"
(() => {{
  const selectors = {selectors};
  const value = {value};
  let el = null;
  for (const s of selectors) {{
    el = document.querySelector(s);
    if (el) break;
  }}
  if (!el) return false;
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  el.focus();
  if (setter) setter.call(el, value);
  else el.value = value;
  el.dispatchEvent(new InputEvent('input', {{ bubbles: true, cancelable: true, inputType: 'insertText', data: value }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return true;
}})()
"#,
            selectors = serde_json::to_string(selectors).unwrap_or_else(|_| "[]".into()),
            value = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
        );
        if !cdp.evaluate(session, &fallback)?.as_bool().unwrap_or(false) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn submit_google_next(cdp: &mut Cdp, session: &str, field_selectors: &[&str]) {
    let _ = focus_field(cdp, session, field_selectors);
    thread::sleep(Duration::from_millis(60));
    let _ = cdp.press_enter(session);
    thread::sleep(Duration::from_millis(160));
    let _ = click_next_button(cdp, session);
}

fn focus_field(cdp: &mut Cdp, session: &str, selectors: &[&str]) -> Result<bool, String> {
    let expr = format!(
        r#"
(() => {{
  const selectors = {selectors};
  for (const s of selectors) {{
    const el = document.querySelector(s);
    if (!el) continue;
    el.focus();
    return true;
  }}
  return false;
}})()
"#,
        selectors = serde_json::to_string(selectors).unwrap_or_else(|_| "[]".into())
    );
    Ok(cdp.evaluate(session, &expr)?.as_bool().unwrap_or(false))
}

fn click_next_button(cdp: &mut Cdp, session: &str) -> Result<bool, String> {
    click_by_finder(cdp, session, FIND_NEXT_JS)
}

fn click_allow_button(cdp: &mut Cdp, session: &str) -> Result<bool, String> {
    click_by_eval(cdp, session, FIND_ALLOW_JS)
}

fn click_select_all(cdp: &mut Cdp, session: &str) -> Result<bool, String> {
    let _ = cdp.evaluate(session, CLICK_SELECT_ALL_EVAL_JS);
    click_by_eval(cdp, session, FIND_SELECT_ALL_JS)
}

fn click_unchecked_consent_box(cdp: &mut Cdp, session: &str) -> Result<bool, String> {
    click_by_eval(cdp, session, FIND_UNCHECKED_CONSENT_JS)
}

fn click_chrome_signin_dom(cdp: &mut Cdp, session: &str, continue_as: bool) -> Result<bool, String> {
    if continue_as {
        click_labeled(
            cdp,
            session,
            &[
                "身份继续",
                "continue as",
                "以该账号继续",
                "sign in to chrome",
                "登录 chrome",
            ],
        )
    } else {
        click_labeled(
            cdp,
            session,
            &[
                "不登录的情况下使用",
                "不登录的情况下使用 chrome",
                "use chrome without an account",
                "without an account",
                "without signing in",
            ],
        )
    }
}

fn handle_chrome_signin_native(job: &LoginJob) -> bool {
    #[cfg(windows)]
    {
        let pids = chrome::matching_pids(&job.profile_id, &job.user_data_dir);
        crate::win_signin::handle_prompt(&pids, job.chrome_signin_continue)
    }
    #[cfg(not(windows))]
    {
        let _ = job;
        false
    }
}

fn dismiss_chrome_signin_bubble(job: &LoginJob, timeout: Duration) {
    #[cfg(windows)]
    {
        let pids = chrome::matching_pids(&job.profile_id, &job.user_data_dir);
        let _ = crate::win_signin::dismiss_until_gone(&pids, job.chrome_signin_continue, timeout);
    }
    #[cfg(not(windows))]
    {
        let _ = (job, timeout);
    }
}

fn click_terms_checkboxes(cdp: &mut Cdp, session: &str) -> Result<bool, String> {
    click_by_eval(
        cdp,
        session,
        r#"
(() => {
  const boxes = [...document.querySelectorAll('input[type="checkbox"]')];
  for (const el of boxes) {
    if (el.checked || el.disabled) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 4 || r.height < 4) continue;
    return { ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 };
  }
  return { ok: false };
})()
"#,
    )
}

fn click_google_button(cdp: &mut Cdp, session: &str) -> Result<bool, String> {
    if click_by_finder(cdp, session, FIND_GOOGLE_BTN_JS)? {
        return Ok(true);
    }
    Ok(cdp
        .evaluate(session, CLICK_GOOGLE_JS)?
        .as_str()
        .map(|s| !s.is_empty())
        .unwrap_or(false))
}

const ACK_LABELS: &[&str] = &[
    "我了解",
    "我已了解",
    "我理解",
    "知道了",
    "i understand",
    "i agree",
    "got it",
    "accept",
    "acknowledge",
    "接受",
    "同意",
    "继续",
];

fn scroll_terms_everywhere(cdp: &mut Cdp, current_session: &str) {
    scroll_terms_to_bottom(cdp, current_session);
    let Ok(result) = cdp.call("Target.getTargets", json!({}), None) else {
        return;
    };
    let Some(infos) = result.get("targetInfos").and_then(Value::as_array) else {
        return;
    };
    let targets: Vec<(String, String)> = infos
        .iter()
        .filter_map(|t| {
            let ty = t.get("type").and_then(Value::as_str).unwrap_or("");
            if ty != "iframe" && ty != "page" {
                return None;
            }
            let url = t.get("url").and_then(Value::as_str).unwrap_or("");
            if !url.contains("accounts.google.com") {
                return None;
            }
            let id = t.get("targetId").and_then(Value::as_str)?;
            Some((id.to_string(), url.to_string()))
        })
        .collect();
    for (id, _) in targets {
        if let Ok(session) = cdp.ensure_session(&id) {
            if session != current_session {
                scroll_terms_to_bottom(cdp, &session);
            }
        }
    }
}

fn scroll_terms_to_bottom(cdp: &mut Cdp, session: &str) {
    let info = cdp.evaluate(session, SCROLL_TERMS_JS).ok();
    let x = info
        .as_ref()
        .and_then(|v| v.get("x"))
        .and_then(Value::as_f64)
        .unwrap_or(400.0);
    let y = info
        .as_ref()
        .and_then(|v| v.get("y"))
        .and_then(Value::as_f64)
        .unwrap_or(320.0);
    let remaining = info
        .as_ref()
        .and_then(|v| v.get("remaining"))
        .and_then(Value::as_f64)
        .unwrap_or(1200.0)
        .max(400.0);

    let _ = cdp.click_xy(session, x, y);
    thread::sleep(Duration::from_millis(80));
    let _ = cdp.press_end(session);
    let steps = ((remaining / 420.0).ceil() as i32).clamp(3, 12);
    for _ in 0..steps {
        let _ = cdp.wheel(session, x, y, 520.0);
        thread::sleep(Duration::from_millis(70));
    }
    let _ = cdp.evaluate(session, SCROLL_TERMS_JS);
}

fn click_labeled(cdp: &mut Cdp, session: &str, labels: &[&str]) -> Result<bool, String> {
    click_labeled_inner(cdp, session, labels, false)
}

fn click_labeled_enabled(cdp: &mut Cdp, session: &str, labels: &[&str]) -> Result<bool, String> {
    click_labeled_inner(cdp, session, labels, true)
}

fn click_labeled_inner(
    cdp: &mut Cdp,
    session: &str,
    labels: &[&str],
    require_enabled: bool,
) -> Result<bool, String> {
    let expr = format!(
        r#"
(() => {{
  const labels = {labels};
  const requireEnabled = {require_enabled};
  const visible = (el) => {{
    if (!el) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) return false;
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return false;
    return true;
  }};
  const disabled = (el) => {{
    if (!el) return true;
    if (el.disabled) return true;
    if (el.getAttribute('aria-disabled') === 'true') return true;
    return !!el.closest('[aria-disabled="true"], [disabled]');
  }};
  const nodes = [...document.querySelectorAll('button, div[role="button"], a, span, input[type="submit"]')];
  for (const el of nodes) {{
    if (!visible(el)) continue;
    const t = (el.innerText || el.value || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!t || t.length > 48) continue;
    if (labels.some((l) => t === l || (l.length >= 4 && t.includes(l)))) {{
      const clickable = el.closest('button, div[role="button"], a, input[type="submit"]') || el;
      if (requireEnabled && disabled(clickable)) continue;
      const r = clickable.getBoundingClientRect();
      return {{ ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 }};
    }}
  }}
  return {{ ok: false }};
}})()
"#,
        labels = serde_json::to_string(labels).unwrap_or_else(|_| "[]".into()),
        require_enabled = if require_enabled { "true" } else { "false" }
    );
    click_by_eval(cdp, session, &expr)
}

fn click_by_finder(cdp: &mut Cdp, session: &str, finder: &str) -> Result<bool, String> {
    click_by_eval(cdp, session, finder)
}

fn click_by_eval(cdp: &mut Cdp, session: &str, expr: &str) -> Result<bool, String> {
    let found = cdp.evaluate(session, expr)?;
    let ok = found.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        return Ok(false);
    }
    let x = found.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = found.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    if x <= 0.0 && y <= 0.0 {
        return Ok(false);
    }
    cdp.click_xy(session, x, y)?;
    Ok(true)
}

const PROBE_JS: &str = r#"
(() => {
  const href = String(location.href || '');
  const hrefL = href.toLowerCase();
  const text = String(document.body && document.body.innerText || '').toLowerCase().slice(0, 8000);
  const q = (s) => document.querySelector(s);
  const hasText = (parts) => parts.some((p) => text.includes(p));
  let kind = 'unknown';
  if (hrefL.includes('accounts.google.com')) {
    if (hasText(['not a robot', 'recaptcha', 'unusual traffic', '验证你不是机器人'])) kind = 'captcha';
    else if (hasText(['this browser or app may not be secure', '浏览器或应用可能不安全'])) kind = 'google_insecure_browser';
    else if (hrefL.includes('signin-dice') || hrefL.includes('sync-confirmation') || hrefL.includes('signin-intercept') || (hasText(['不登录的情况下使用', 'use chrome without', 'without an account']) && hasText(['身份继续', 'continue as', '登录 chrome', 'sign in to chrome']))) kind = 'chrome_signin';
    else if (hrefL.includes('/speedbump/') || hrefL.includes('workspacetermsofservice') || hasText(['我了解', 'i understand', 'workspace terms', 'workspace 服务条款', '工作区服务条款'])) kind = 'google_speedbump';
    else if (hasText(['2-step', 'two-step', 'verification code', 'authenticator', '两步验证', '验证码'])
      && (q('input[type=tel]') || q('#totpPin') || q('input[name=totpPin]'))) kind = 'totp';
    else if (hasText(['phone number', 'text message', '手机', '短信']) && q('input[type=tel]')) kind = 'phone';
    else if (hrefL.includes('/consent') || hrefL.includes('/signin/oauth/v3/consent') || hasText(['google will allow', 'will allow migoo', 'access this info', 'wants to access', 'wants access to your google account', 'select what', 'select all', '将允许', '访问此信息', '访问以下信息', '有关你的信息', '想要访问', '可以访问'])) kind = 'google_consent';
    else if (hrefL.includes('accountchooser') || hrefL.includes('oauthchooseaccount') || hrefL.includes('/signin/oauth/id') || hasText(['choose an account', 'choose an account to continue', '选择账号', '选择一个账号', '选择帐户', '选择一个帐户', '选择帐号', '要使用哪个账号', '使用哪个帐号'])) kind = 'google_chooser';
    else if (hrefL.includes('/challenge/pwd') || hrefL.includes('/signin/pwd') || q('input[name=Passwd]') || (q('input[type=password]') && hasText(['password', '密码']))) kind = 'google_password';
    else if (hrefL.includes('/signin/identifier') || q('#identifierId') || q('input[name=identifier]') || (q('input[type=email]') && hasText(['email or phone', '邮箱', '电子邮件', '电话']))) kind = 'google_email';
    else if (hasText(['confirm your recovery email', 'recovery email', '辅助邮箱', '恢复电子邮件', '验证辅助'])) kind = 'google_recovery';
    else if (hasText(['welcome', 'i agree'])) kind = 'google_continue';
    else kind = 'google_other';
  } else if (hrefL.includes('migoo.ai')) {
    if (hasText(['continue with google', 'sign in with google', '使用 google'])) kind = 'migoo_login';
    else if (hasText(['choose an account', '选择账号', '选择一个账号', '选择帐户', '选择帐号'])) kind = 'google_chooser';
    else if (document.readyState === 'complete' && text.length > 80) kind = 'migoo_app';
    else kind = 'unknown';
  }
  return { href, kind, ready: document.readyState };
})()
"#;

const SCROLL_TERMS_JS: &str = r#"
(() => {
  const consider = [];
  const walk = (root) => {
    if (!root || !root.querySelectorAll) return;
    for (const el of root.querySelectorAll('*')) {
      try {
        const sh = el.scrollHeight || 0;
        const ch = el.clientHeight || 0;
        if (sh <= ch + 20) {
          if (el.shadowRoot) walk(el.shadowRoot);
          continue;
        }
        const s = getComputedStyle(el);
        const oy = s.overflowY || s.overflow;
        const canScroll = oy === 'auto' || oy === 'scroll' || oy === 'overlay' || el === document.scrollingElement;
        if (!canScroll && sh - ch < 80) {
          if (el.shadowRoot) walk(el.shadowRoot);
          continue;
        }
        el.scrollTop = sh;
        el.scrollTo?.({ top: sh, behavior: 'instant' });
        el.dispatchEvent(new Event('scroll', { bubbles: true }));
        const r = el.getBoundingClientRect();
        if (r.width >= 40 && r.height >= 40) {
          consider.push({
            overflow: sh - ch,
            remaining: Math.max(0, sh - ch - (el.scrollTop || 0)),
            x: r.x + r.width / 2,
            y: r.y + Math.min(r.height / 2, 180)
          });
        }
      } catch (e) {}
      if (el.shadowRoot) walk(el.shadowRoot);
    }
  };
  walk(document);
  const root = document.scrollingElement || document.documentElement;
  if (root) {
    root.scrollTop = root.scrollHeight;
    window.scrollTo(0, root.scrollHeight);
    window.dispatchEvent(new Event('scroll'));
  }
  consider.sort((a, b) => b.overflow - a.overflow);
  const best = consider[0];
  if (!best) return { ok: false, x: 400, y: 300, remaining: 800 };
  return { ok: true, x: best.x, y: best.y, remaining: best.remaining, overflow: best.overflow };
})()
"#;

const CLICK_SELECT_ALL_EVAL_JS: &str = r#"
(() => {
  const labels = ['select all', '全选', 'select all permissions', '选择全部'];
  const nodes = [...document.querySelectorAll('div, span, label')];
  for (const el of nodes) {
    const t = (el.innerText || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!labels.includes(t)) continue;
    const id = el.id;
    let input = id ? document.querySelector('input[type="checkbox"][aria-labelledby="' + id + '"]') : null;
    const row = el.closest('[jsname="wQNmvb"], [data-option-jsname], .sfqPrd');
    if (!input && row) input = row.querySelector('input[type="checkbox"]');
    const box = input && (input.closest('.VfPpkd-MPu53c') || input.closest('[jsname="ornU0b"]'));
    if (box) box.click();
    if (input) {
      input.click();
      if (!input.checked) {
        input.checked = true;
        input.dispatchEvent(new Event('change', { bubbles: true }));
        input.dispatchEvent(new Event('click', { bubbles: true }));
      }
    }
    if (row) row.click();
    return !!(input && input.checked);
  }
  return false;
})()
"#;

const FIND_ALLOW_JS: &str = r#"
(() => {
  const visible = (el) => {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) return false;
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return false;
    return true;
  };
  const disabled = (el) => {
    if (!el) return true;
    if (el.disabled) return true;
    if (el.getAttribute('aria-disabled') === 'true') return true;
    return !!el.closest('[aria-disabled="true"], [disabled]');
  };
  const deny = ['cancel', '取消', 'deny', '拒绝', 'dismiss', '关闭', 'not now', '以后再说', 'no thanks'];
  const allowExact = ['allow', '允许', 'continue', '继续', 'confirm', '确认', 'accept', '接受'];
  const hits = [];
  const nodes = [...document.querySelectorAll('button, div[role="button"], input[type="submit"]')];
  for (const el of nodes) {
    if (!visible(el) || disabled(el)) continue;
    const t = (el.innerText || el.value || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!t || t.length > 24) continue;
    if (t.includes('@')) continue;
    if (deny.some((d) => t === d || t.includes(d))) continue;
    if (!allowExact.includes(t)) continue;
    const r = el.getBoundingClientRect();
    hits.push({ el, x: r.x + r.width / 2, y: r.y + r.height / 2, right: r.right });
  }
  hits.sort((a, b) => b.right - a.right);
  if (!hits.length) return { ok: false };
  const btn = hits[0].el;
  try {
    btn.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    const scroller = btn.closest('[style*="overflow"], .VfPpkd-wzTs2d, [jsname]');
    if (scroller && scroller.scrollHeight > scroller.clientHeight + 8) {
      scroller.scrollTop = scroller.scrollHeight;
    }
  } catch (e) {}
  const r = btn.getBoundingClientRect();
  return { ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 };
})()
"#;

const SCROLL_CONTINUE_INTO_VIEW_JS: &str = r#"
(() => {
  const labels = ['continue', '允许', 'allow', '继续'];
  const scrollAll = () => {
    const root = document.scrollingElement || document.documentElement;
    if (root) {
      root.scrollTop = root.scrollHeight;
      window.scrollTo(0, root.scrollHeight);
    }
    for (const el of document.querySelectorAll('div, section, main')) {
      try {
        if (el.scrollHeight > el.clientHeight + 24) {
          el.scrollTop = el.scrollHeight;
        }
      } catch (e) {}
    }
  };
  scrollAll();
  const nodes = [...document.querySelectorAll('button, div[role="button"], input[type="submit"], span')];
  for (const el of nodes) {
    const t = (el.innerText || el.value || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!labels.includes(t)) continue;
    const btn = el.closest('button, div[role="button"]') || el;
    btn.scrollIntoView({ block: 'end', inline: 'nearest', behavior: 'instant' });
    const parent = btn.parentElement;
    if (parent && parent.scrollHeight > parent.clientHeight + 8) {
      parent.scrollTop = parent.scrollHeight;
    }
    scrollAll();
    btn.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    return true;
  }
  return false;
})()
"#;

const FIND_SELECT_ALL_JS: &str = r#"
(() => {
  const labels = ['select all', '全选', 'select all permissions', '选择全部'];
  const boxOf = (input) =>
    input.closest('.VfPpkd-MPu53c') ||
    input.closest('[jsname="ornU0b"]') ||
    input.closest('[data-is-touch-wrapper]') ||
    input.closest('[jsname="wQNmvb"]') ||
    input;
  const labelNodes = [...document.querySelectorAll('div, span, label')];
  for (const el of labelNodes) {
    const t = (el.innerText || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!labels.includes(t)) continue;
    const id = el.id;
    let input = null;
    if (id) {
      try {
        input = document.querySelector('input[type="checkbox"][aria-labelledby="' + id + '"]');
      } catch (e) {}
    }
    const row = el.closest('[jsname="wQNmvb"], [data-option-jsname], .sfqPrd');
    if (!input && row) input = row.querySelector('input[type="checkbox"]');
    if (input && input.checked) return { ok: false, already: true };
    const box = input ? boxOf(input) : row || el;
    const r = box.getBoundingClientRect();
    if (r.width < 4 || r.height < 4) continue;
    return { ok: true, x: r.x + Math.min(16, r.width / 2), y: r.y + r.height / 2 };
  }
  const first = document.querySelector('[jsname="ornU0b"] input[type="checkbox"], input.VfPpkd-muHVFf-bMcfAe[type="checkbox"]');
  if (first && !first.checked) {
    const box = boxOf(first);
    const r = box.getBoundingClientRect();
    if (r.width >= 4 && r.height >= 4) {
      return { ok: true, x: r.x + Math.min(16, r.width / 2), y: r.y + r.height / 2 };
    }
  }
  return { ok: false };
})()
"#;

const FIND_UNCHECKED_CONSENT_JS: &str = r#"
(() => {
  const boxOf = (input) =>
    input.closest('.VfPpkd-MPu53c') ||
    input.closest('[jsname="ornU0b"]') ||
    input.closest('[data-is-touch-wrapper]') ||
    input.closest('[jsname="wQNmvb"]') ||
    input;
  const inputs = [...document.querySelectorAll('input[type="checkbox"]')];
  for (const input of inputs) {
    if (input.checked || input.disabled) continue;
    const row = input.closest('[jsname="wQNmvb"], [data-option-jsname], .sfqPrd, li, label') || input.parentElement;
    const rowText = (row && row.innerText || '').toLowerCase();
    if (rowText.includes('@') || rowText.includes('cancel') || rowText.includes('取消')) continue;
    const box = boxOf(input);
    let r = box.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) {
      if (!row) continue;
      r = row.getBoundingClientRect();
      if (r.height < 8) continue;
      return { ok: true, x: r.x + 16, y: r.y + r.height / 2 };
    }
    return { ok: true, x: r.x + Math.min(16, r.width / 2), y: r.y + r.height / 2 };
  }
  return { ok: false };
})()
"#;

const FIND_NEXT_JS: &str = r#"
(() => {
  const visible = (el) => {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) return false;
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return false;
    return true;
  };
  const disabled = (el) => {
    if (!el) return true;
    if (el.disabled) return true;
    if (el.getAttribute('aria-disabled') === 'true') return true;
    return !!el.closest('[aria-disabled="true"], [disabled]');
  };
  const box = (el) => {
    const r = el.getBoundingClientRect();
    return { ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 };
  };
  const labels = new Set(['next', '下一步', 'continue', '继续', 'verify', '验证', '确认', 'sign in', '登录', '我了解', 'i understand', '接受', '同意']);
  const preferred = [
    document.querySelector('#passwordNext button'),
    document.querySelector('#identifierNext button'),
    document.querySelector('#passwordNext'),
    document.querySelector('#identifierNext'),
  ];
  for (const el of preferred) {
    const target = el && el.querySelector && el.tagName !== 'BUTTON' ? (el.querySelector('button') || el) : el;
    if (visible(target) && !disabled(target)) return box(target);
  }
  for (const el of document.querySelectorAll('button[jsname="LgbsSe"]')) {
    if (!visible(el) || disabled(el)) continue;
    const t = (el.innerText || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!t || labels.has(t) || t.includes('next') || t.includes('下一步')) return box(el);
  }
  const nodes = [...document.querySelectorAll('button, div[role="button"], input[type="submit"], span')];
  for (const el of nodes) {
    if (!visible(el) || disabled(el)) continue;
    const t = (el.innerText || el.value || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!labels.has(t)) continue;
    const clickable = el.closest('button, div[role="button"]') || el;
    if (visible(clickable) && !disabled(clickable)) return box(clickable);
  }
  for (const el of preferred) {
    const target = el && el.querySelector && el.tagName !== 'BUTTON' ? (el.querySelector('button') || el) : el;
    if (visible(target)) return box(target);
  }
  return { ok: false };
})()
"#;

const FIND_GOOGLE_BTN_JS: &str = r#"
(() => {
  const visible = (el) => {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    if (r.width < 8 || r.height < 8) return false;
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || Number(s.opacity) === 0) return false;
    return true;
  };
  const box = (el) => {
    const r = el.getBoundingClientRect();
    return { ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 };
  };
  const nodes = [...document.querySelectorAll('button, a, [role="button"], div')];
  for (const el of nodes) {
    if (!visible(el)) continue;
    const t = (el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!t || t.length > 80) continue;
    if (t.includes('continue with google') || t.includes('sign in with google') || t.includes('使用 google')) {
      return box(el);
    }
  }
  return { ok: false };
})()
"#;

const CLICK_GOOGLE_JS: &str = r#"
(() => {
  const nodes = [...document.querySelectorAll('button, a, [role="button"], div')];
  for (const el of nodes) {
    const t = (el.innerText || el.getAttribute('aria-label') || '').replace(/\s+/g, ' ').trim().toLowerCase();
    if (!t || t.length > 80) continue;
    if (t.includes('continue with google') || t.includes('sign in with google') || t.includes('使用 google')) {
      el.click();
      return t;
    }
  }
  return '';
})()
"#;
