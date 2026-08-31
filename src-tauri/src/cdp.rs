//! Minimal Chrome DevTools Protocol client over a localhost WebSocket.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::Uri;
use tungstenite::{Message, WebSocket};

pub struct Cdp {
    ws: WebSocket<TcpStream>,
    next_id: u64,
    sessions: HashMap<String, String>,
    stealth: HashMap<String, bool>,
}

impl Cdp {
    pub fn connect(url: &str, timeout: Duration) -> Result<Self, String> {
        let uri: Uri = url
            .parse()
            .map_err(|e| format!("DevTools 地址无效：{e}"))?;
        if uri.scheme_str() != Some("ws") {
            return Err("DevTools 只支持本机 ws://".into());
        }
        let host = uri.host().unwrap_or("127.0.0.1");
        let port = uri.port_u16().unwrap_or(80);
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("无法解析 DevTools 地址：{e}"))?
            .next()
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], port)));
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("无法连接 Chrome DevTools：{e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(6)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(6)));
        let _ = stream.set_nodelay(true);

        let mut request = url
            .into_client_request()
            .map_err(|e| format!("无法构造 DevTools 请求：{e}"))?;
        request.headers_mut().insert(
            tungstenite::http::header::ORIGIN,
            tungstenite::http::HeaderValue::from_static("http://127.0.0.1"),
        );
        let (ws, _) = tungstenite::client(request, stream)
            .map_err(|e| format!("Chrome DevTools 握手失败：{e}"))?;

        Ok(Self {
            ws,
            next_id: 1,
            sessions: HashMap::new(),
            stealth: HashMap::new(),
        })
    }

    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(session) = session_id {
            msg["sessionId"] = json!(session);
        }
        self.ws
            .send(Message::Text(msg.to_string()))
            .map_err(|e| format!("CDP 发送失败：{e}"))?;

        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if Instant::now() > deadline {
                return Err(format!("CDP {method} 超时"));
            }
            let message = match self.ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(err))
                    if err.kind() == ErrorKind::WouldBlock
                        || err.kind() == ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(e) => return Err(format!("CDP 读取失败：{e}")),
            };
            match message {
                Message::Text(text) => {
                    let v: Value = serde_json::from_str(&text)
                        .map_err(|e| format!("CDP JSON 无效：{e}"))?;
                    if v.get("id") == Some(&json!(id)) {
                        if let Some(err) = v.get("error") {
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown");
                            return Err(format!("CDP {method} 失败：{message}"));
                        }
                        return Ok(v.get("result").cloned().unwrap_or(json!({})));
                    }
                }
                Message::Ping(payload) => {
                    let _ = self.ws.send(Message::Pong(payload));
                }
                Message::Close(_) => return Err("Chrome DevTools 连接已关闭".into()),
                Message::Pong(_) | Message::Frame(_) | Message::Binary(_) => {}
            }
        }
    }

    pub fn evaluate(&mut self, session: &str, expression: &str) -> Result<Value, String> {
        let result = self.call(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": false,
                "userGesture": true,
            }),
            Some(session),
        )?;
        if result.get("exceptionDetails").is_some() {
            let text = result
                .pointer("/exceptionDetails/text")
                .and_then(Value::as_str)
                .unwrap_or("script error");
            return Err(format!("页面脚本错误：{text}"));
        }
        Ok(result
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn pick_page(&mut self) -> Result<(String, String), String> {
        let result = self.call("Target.getTargets", json!({}), None)?;
        let infos = result
            .get("targetInfos")
            .and_then(Value::as_array)
            .ok_or_else(|| "Chrome 没有返回标签页列表".to_string())?;

        let mut best: Option<(i32, String, String)> = None;
        for t in infos {
            let ty = t.get("type").and_then(Value::as_str).unwrap_or("");
            if ty != "page" && ty != "webview" && ty != "iframe" {
                continue;
            }
            let url = t.get("url").and_then(Value::as_str).unwrap_or("").to_string();
            if url.starts_with("devtools://") || url.starts_with("chrome-extension://") {
                continue;
            }
            let id = t
                .get("targetId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            let mut score = 0i32;
            if url.contains("signin-dice")
                || url.contains("sync-confirmation")
                || url.contains("signin-intercept")
            {
                score += 160;
            }
            if url.to_lowercase().contains("accountchooser")
                || url.to_lowercase().contains("oauthchooseaccount")
            {
                score += 140;
            }
            if url.contains("accounts.google.com") {
                score += 120;
            }
            if url.contains("migoo.ai") {
                score += 60;
            }
            if url.starts_with("https://") {
                score += 8;
            }
            if url == "about:blank" || url.is_empty() {
                score -= 20;
            }
            if ty == "iframe" {
                score -= 5;
            }
            match &best {
                Some((best_score, _, _)) if *best_score >= score => {}
                _ => best = Some((score, id, url)),
            }
        }
        best.map(|(_, id, url)| (id, url))
            .ok_or_else(|| "还没有可用的页面".into())
    }

    pub fn ensure_session(&mut self, target_id: &str) -> Result<String, String> {
        if let Some(existing) = self.sessions.get(target_id) {
            return Ok(existing.clone());
        }
        let result = self.call(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            None,
        )?;
        let session = result
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| "attachToTarget 没有 sessionId".to_string())?
            .to_string();
        self.sessions
            .insert(target_id.to_string(), session.clone());
        let _ = self.call("Runtime.enable", json!({}), Some(&session));
        let _ = self.call("Page.enable", json!({}), Some(&session));
        Ok(session)
    }

    pub fn bring_front(&mut self, session: &str, target_id: &str) -> Result<(), String> {
        let _ = self.call("Target.activateTarget", json!({ "targetId": target_id }), None);
        let _ = self.call("Page.bringToFront", json!({}), Some(session));
        Ok(())
    }

    pub fn insert_text(&mut self, session: &str, text: &str) -> Result<(), String> {
        self.call("Input.insertText", json!({ "text": text }), Some(session))?;
        Ok(())
    }

    pub fn press_enter(&mut self, session: &str) -> Result<(), String> {
        let base = json!({
            "key": "Enter",
            "code": "Enter",
            "windowsVirtualKeyCode": 13,
            "nativeVirtualKeyCode": 13,
            "unmodifiedText": "\r",
            "text": "\r",
        });
        for ty in ["rawKeyDown", "char", "keyUp"] {
            let mut params = base.clone();
            params["type"] = json!(ty);
            if ty == "keyUp" {
                params["text"] = json!("");
                params["unmodifiedText"] = json!("");
            }
            self.call("Input.dispatchKeyEvent", params, Some(session))?;
        }
        Ok(())
    }

    pub fn press_end(&mut self, session: &str) -> Result<(), String> {
        for ty in ["rawKeyDown", "keyUp"] {
            self.call(
                "Input.dispatchKeyEvent",
                json!({
                    "type": ty,
                    "key": "End",
                    "code": "End",
                    "windowsVirtualKeyCode": 35,
                    "nativeVirtualKeyCode": 35,
                }),
                Some(session),
            )?;
        }
        Ok(())
    }

    pub fn wheel(&mut self, session: &str, x: f64, y: f64, delta_y: f64) -> Result<(), String> {
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": 0,
                "deltaY": delta_y,
                "pointerType": "mouse",
            }),
            Some(session),
        )?;
        Ok(())
    }

    pub fn click_xy(&mut self, session: &str, x: f64, y: f64) -> Result<(), String> {
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
                "button": "none",
                "pointerType": "mouse",
            }),
            Some(session),
        )?;
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mousePressed",
                "x": x,
                "y": y,
                "button": "left",
                "clickCount": 1,
                "pointerType": "mouse",
            }),
            Some(session),
        )?;
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseReleased",
                "x": x,
                "y": y,
                "button": "left",
                "clickCount": 1,
                "pointerType": "mouse",
            }),
            Some(session),
        )?;
        Ok(())
    }

    pub fn hide_webdriver(&mut self, session: &str) -> Result<(), String> {
        if self.stealth.get(session).copied().unwrap_or(false) {
            return Ok(());
        }
        let source = r#"
Object.defineProperty(navigator, 'webdriver', { get: () => undefined });
"#;
        let _ = self.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": source }),
            Some(session),
        );
        let _ = self.evaluate(session, source);
        self.stealth.insert(session.to_string(), true);
        Ok(())
    }
}
