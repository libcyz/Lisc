use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use crate::model::BackendEvent;
use crate::netease::{NeteaseClient, QrPollStatus};

#[derive(Debug, Clone, Serialize)]
struct WebLoginState {
    phase: String,   // "waiting" | "scanned" | "success" | "expired" | "error"
    message: String,
    svg: String,
    unikey: String,
    done: bool,
}

pub struct WebLoginHandle {
    cancel_tx: watch::Sender<bool>,
}

impl WebLoginHandle {
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }
}

fn render_qr_svg(content: &str) -> Result<String> {
    let code = QrCode::new(content.as_bytes()).context("failed to encode QR code")?;
    let xml = code
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#111827"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    Ok(xml)
}

pub fn open_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };

    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("无法自动唤起系统浏览器")?;
    Ok(())
}

/// Starts an Antigravity-style browser QR login flow:
/// 1. Binds an ephemeral local HTTP server on `127.0.0.1:0`.
/// 2. Fetches NetEase QR `unikey` and renders crisp inline SVG on the local webpage.
/// 3. Launches the user's system browser to `http://127.0.0.1:<port>/`.
/// 4. Background task polls NetEase `/weapi/login/qrcode/client/login`; upon 803,
///    cookies are persisted to `~/.local/share/go-musicfox/cookie` and the server exits cleanly.
pub async fn start_web_qr_login(
    client: NeteaseClient,
    event_tx: UnboundedSender<BackendEvent>,
) -> Result<WebLoginHandle> {
    let (unikey, qr_url) = client.qr_get_key().await?;
    let qr_svg = render_qr_svg(&qr_url)?;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("无法绑定本地登录服务端口")?;
    let addr = listener.local_addr()?;
    let login_page_url = format!("http://127.0.0.1:{}/", addr.port());

    let state = Arc::new(Mutex::new(WebLoginState {
        phase: "waiting".to_string(),
        message: "请使用网易云音乐 App 扫描上方二维码".to_string(),
        svg: qr_svg,
        unikey,
        done: false,
    }));

    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let _ = event_tx.send(BackendEvent::WebLoginStarted {
        url: login_page_url.clone(),
    });
    if let Err(e) = open_in_browser(&login_page_url) {
        let _ = event_tx.send(BackendEvent::WebLoginStatus(format!(
            "{e}，请手动打开: {login_page_url}"
        )));
    }

    // Background polling loop
    let poll_state = Arc::clone(&state);
    let poll_client = client.clone();
    let poll_tx = event_tx.clone();
    let mut poll_cancel = cancel_rx.clone();
    let poll_cancel_trigger = cancel_tx.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                _ = poll_cancel.changed() => {
                    if *poll_cancel.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let (unikey, done, phase) = {
                        let g = poll_state.lock().unwrap();
                        (g.unikey.clone(), g.done, g.phase.clone())
                    };
                    if done || phase == "expired" || unikey.is_empty() {
                        continue;
                    }
                    match poll_client.qr_check_status(&unikey).await {
                        Ok(QrPollStatus::WaitingScan) => {
                            let mut g = poll_state.lock().unwrap();
                            g.phase = "waiting".to_string();
                            g.message = "等待使用网易云音乐 App 扫码...".to_string();
                        }
                        Ok(QrPollStatus::WaitingConfirm) => {
                            {
                                let mut g = poll_state.lock().unwrap();
                                g.phase = "scanned".to_string();
                                g.message = "已扫码，请在手机端点击确认登录".to_string();
                            }
                            let _ = poll_tx.send(BackendEvent::WebLoginStatus(
                                "已扫码，请在手机端确认登录...".to_string(),
                            ));
                        }
                        Ok(QrPollStatus::Expired) => {
                            {
                                let mut g = poll_state.lock().unwrap();
                                g.phase = "expired".to_string();
                                g.message = "二维码已过期，请点击下方按钮刷新".to_string();
                            }
                            let _ = poll_tx.send(BackendEvent::WebLoginStatus(
                                "二维码已过期，可在网页点击刷新".to_string(),
                            ));
                        }
                        Ok(QrPollStatus::Success) => {
                            let user = poll_client.account_info().await.ok().flatten();
                            {
                                let mut g = poll_state.lock().unwrap();
                                g.phase = "success".to_string();
                                g.message = match &user {
                                    Some(u) => format!("登录成功（{}），已同步至终端，可关闭本页面！", u.nickname),
                                    None => "登录成功，Cookie 已保存，可关闭本页面！".to_string(),
                                };
                                g.done = true;
                            }
                            let _ = poll_tx.send(BackendEvent::WebLoginFinished { user });
                            // Give browser 4s to observe final "success" status before closing server
                            tokio::time::sleep(Duration::from_secs(4)).await;
                            let _ = poll_cancel_trigger.send(true);
                            break;
                        }
                        Ok(QrPollStatus::Unknown(code, msg)) => {
                            let text = format!("登录状态异常 (code={code}): {msg}");
                            {
                                let mut g = poll_state.lock().unwrap();
                                g.phase = "error".to_string();
                                g.message = text.clone();
                            }
                            let _ = poll_tx.send(BackendEvent::WebLoginStatus(text));
                        }
                        Err(e) => {
                            let _ = poll_tx.send(BackendEvent::WebLoginStatus(format!(
                                "轮询扫码状态失败: {e}"
                            )));
                        }
                    }
                }
            }
        }
    });

    // Lightweight HTTP/1.1 server loop (no web framework bloat!)
    let srv_state = Arc::clone(&state);
    let srv_client = client;
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    if let Ok((stream, _)) = accept_res {
                        let st = Arc::clone(&srv_state);
                        let cl = srv_client.clone();
                        tokio::spawn(async move {
                            let _ = handle_http_conn(stream, st, cl).await;
                        });
                    }
                }
            }
        }
    });

    Ok(WebLoginHandle { cancel_tx })
}

async fn handle_http_conn(
    mut stream: TcpStream,
    state: Arc<Mutex<WebLoginState>>,
    client: NeteaseClient,
) -> Result<()> {
    let mut buf = [0u8; 2048];
    let n = stream.read(&mut buf).await?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");

    match path {
        "/" | "/login" => {
            let body = LOGIN_HTML;
            write_http(&mut stream, "200 OK", "text/html; charset=utf-8", body.as_bytes()).await?;
        }
        "/api/status" => {
            let snapshot = state.lock().unwrap().clone();
            let json = serde_json::to_vec(&snapshot)?;
            write_http(&mut stream, "200 OK", "application/json; charset=utf-8", &json).await?;
        }
        "/api/refresh" => {
            match client.qr_get_key().await.and_then(|(k, url)| {
                let svg = render_qr_svg(&url)?;
                Ok((k, svg))
            }) {
                Ok((new_key, new_svg)) => {
                    let snapshot = {
                        let mut g = state.lock().unwrap();
                        g.unikey = new_key;
                        g.svg = new_svg;
                        g.phase = "waiting".to_string();
                        g.message = "二维码已刷新，请使用网易云音乐 App 扫码".to_string();
                        g.done = false;
                        g.clone()
                    };
                    let json = serde_json::to_vec(&snapshot)?;
                    write_http(&mut stream, "200 OK", "application/json; charset=utf-8", &json)
                        .await?;
                }
                Err(e) => {
                    let err_json = serde_json::json!({
                        "phase": "error",
                        "message": format!("刷新失败: {e}")
                    })
                    .to_string();
                    write_http(
                        &mut stream,
                        "500 Internal Server Error",
                        "application/json; charset=utf-8",
                        err_json.as_bytes(),
                    )
                    .await?;
                }
            }
        }
        _ => {
            write_http(&mut stream, "404 Not Found", "text/plain; charset=utf-8", b"Not Found")
                .await?;
        }
    }
    Ok(())
}

async fn write_http(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

const LOGIN_HTML: &str = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>musicfox-rs · 网易云音乐扫码登录</title>
<style>
  * { box-sizing: border-box; }
  body {
    margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center;
    background: #0f172a; color: #e2e8f0; font-family: system-ui, -apple-system, sans-serif;
  }
  .card {
    width: 360px; padding: 28px 24px; border-radius: 16px;
    background: #1e293b; border: 1px solid #334155; text-align: center;
    box-shadow: 0 20px 50px rgba(0,0,0,.45);
  }
  h1 { margin: 0 0 6px; font-size: 20px; font-weight: 600; color: #f8fafc; }
  .sub { margin: 0 0 20px; font-size: 13px; color: #94a3b8; }
  .qr-box {
    width: 260px; height: 260px; margin: 0 auto 18px; padding: 10px;
    background: #fff; border-radius: 12px; display: flex; align-items: center; justify-content: center;
  }
  .qr-box svg { width: 100%; height: 100%; }
  .status {
    min-height: 40px; font-size: 14px; line-height: 1.5; padding: 8px 12px;
    border-radius: 8px; background: #0f172a; color: #cbd5e1;
  }
  .status.scanned { color: #38bdf8; }
  .status.success { color: #4ade80; font-weight: 600; }
  .status.expired, .status.error { color: #fb7185; }
  button {
    margin-top: 14px; padding: 8px 18px; border-radius: 8px; border: none;
    background: #3b82f6; color: #fff; font-size: 14px; cursor: pointer; display: none;
  }
  button:hover { background: #2563eb; }
</style>
</head>
<body>
<div class="card">
  <h1>musicfox-rs 登录</h1>
  <p class="sub">扫码后将自动同步至 go-musicfox 共享登录态</p>
  <div id="qr" class="qr-box">加载中...</div>
  <div id="status" class="status">正在连接本地终端...</div>
  <button id="refresh" onclick="refreshQr()">刷新二维码</button>
</div>
<script>
let timer = null;
function applyState(d) {
  if (d.svg) document.getElementById('qr').innerHTML = d.svg;
  const st = document.getElementById('status');
  st.textContent = d.message || '';
  st.className = 'status ' + (d.phase || '');
  const btn = document.getElementById('refresh');
  btn.style.display = (d.phase === 'expired' || d.phase === 'error') ? 'inline-block' : 'none';
  if (d.done && timer) { clearInterval(timer); timer = null; }
}
async function poll() {
  try {
    const r = await fetch('/api/status');
    if (r.ok) applyState(await r.json());
  } catch (e) {
    // Server closed after completion
    if (timer) { clearInterval(timer); timer = null; }
  }
}
async function refreshQr() {
  document.getElementById('status').textContent = '正在刷新二维码...';
  const r = await fetch('/api/refresh');
  if (r.ok) applyState(await r.json());
}
poll();
timer = setInterval(poll, 1500);
</script>
</body>
</html>
"#;
