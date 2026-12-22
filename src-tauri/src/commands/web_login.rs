use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::commands::{browse, online, settings};
use crate::error::{AppError, AppResult};
use crate::net::pixiv;

const LOGIN_URL: &str = "https://app-api.pixiv.net/web/v1/login";
const CALLBACK_DOMAIN: &str = "app-api.pixiv.net";
const CALLBACK_PATH: &str = "/web/v1/users/auth/pixiv/callback";
const LOGIN_WINDOW_LABEL: &str = "pixiv-login";
const WEB_SIGN_IN_URL: &str =
    "https://accounts.pixiv.net/login?return_to=https%3A%2F%2Fwww.pixiv.net%2F";

/// 网页登录结果事件名；payload 是 `WebLoginResult`，与前端 `EVENT.webLoginResult` 对应。
pub const WEB_LOGIN_EVENT: &str = "web-login-result";

const CALLBACK_SESSION_WAIT: Duration = Duration::from_secs(3);
const WEB_SIGN_IN_WAIT: Duration = Duration::from_secs(120);
const SESSION_POLL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct WebLoginState {
    stage: Mutex<LoginStage>,
}

#[derive(Default)]
enum LoginStage {
    #[default]
    Idle,
    WaitingForCallback(String),
    Finishing,
    UpdatingSession,
}

impl WebLoginState {
    fn start(&self, verifier: String) -> AppResult<()> {
        self.reserve(LoginStage::WaitingForCallback(verifier))
    }

    fn reserve(&self, next: LoginStage) -> AppResult<()> {
        let mut stage = self.stage.lock().unwrap_or_else(|error| error.into_inner());
        if !matches!(*stage, LoginStage::Idle) {
            return Err(AppError::invalid("Pixiv 登录仍在处理中，请稍候"));
        }
        *stage = next;
        Ok(())
    }

    fn begin_finish(&self) -> Option<String> {
        let mut stage = self.stage.lock().ok()?;
        let LoginStage::WaitingForCallback(verifier) = &mut *stage else {
            return None;
        };
        let verifier = std::mem::take(verifier);
        *stage = LoginStage::Finishing;
        Some(verifier)
    }

    fn cancel_callback(&self) -> bool {
        let mut stage = self.stage.lock().unwrap_or_else(|error| error.into_inner());
        if matches!(*stage, LoginStage::WaitingForCallback(_)) {
            *stage = LoginStage::Idle;
            return true;
        }
        false
    }

    fn reset(&self) {
        *self.stage.lock().unwrap_or_else(|error| error.into_inner()) = LoginStage::Idle;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WebLoginResult {
    pub ok: bool,
    pub message: String,
    pub has_web_session: bool,
}

/// 打开 Pixiv 的 App PKCE 登录窗口。
///
/// 用户登录成功后，窗口会跳到 `/web/v1/users/auth/pixiv/callback?code=...`。
/// 这里用 `on_navigation` 在导航发起阶段捕获回调（外部页面加载事件不可靠），
/// 命中后异步用 code + code_verifier 换票并保存凭据；回调导航仍然放行，
/// 让回调页真正加载一次——回调响应里的 Set-Cookie 只有真正发出请求后才会生效。
#[tauri::command]
pub async fn web_login_start(
    app: AppHandle,
    state: tauri::State<'_, WebLoginState>,
) -> AppResult<()> {
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }

    let (code_verifier, code_challenge) = pkce_pair()?;
    let login_url = format!(
        "{LOGIN_URL}?code_challenge={code_challenge}&code_challenge_method=S256&client=pixiv-android"
    );
    let url: Url = login_url
        .parse()
        .map_err(|error| AppError::internal(format!("登录地址无效：{error}")))?;

    state.start(code_verifier)?;
    let app_for_nav = app.clone();
    let window = WebviewWindowBuilder::new(
        &app,
        LOGIN_WINDOW_LABEL,
        WebviewUrl::External(url),
    )
    .incognito(true)
    .title("登录 Pixiv")
    .inner_size(520.0, 760.0)
    .center()
    .on_navigation(move |url| {
        // 在导航阶段捕获回调，比 on_page_load 可靠：外部页面可能不触发页面加载事件。
        // 首次命中回调时提取 code 并异步换票。
        handle_callback(&app_for_nav, url);
        // 始终放行（含回调页）：回调响应里的 Set-Cookie 只有在真正发出请求后才会生效。
        true
    })
    .build()
    .map_err(|error| {
        state.reset();
        AppError::internal(format!("打开 Pixiv 登录窗口失败：{error}"))
    })?;

    // 用户直接关掉登录窗口时也要给前端一个结果，避免一直显示「登录中」。
    let app_for_close = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            if app_for_close.state::<WebLoginState>().cancel_callback() {
                let _ = app_for_close.emit(
                    WEB_LOGIN_EVENT,
                    WebLoginResult {
                        ok: false,
                        message: "登录窗口已关闭，未完成登录".to_string(),
                        has_web_session: false,
                    },
                );
            }
        }
    });

    Ok(())
}

/// 只建立当前账号的网页会话，不走 App 授权、账号切换及订阅流程。
#[tauri::command]
pub async fn refresh_web_session(
    app: AppHandle,
    id: String,
    state: tauri::State<'_, WebLoginState>,
    online_state: tauri::State<'_, online::OnlineClient>,
) -> AppResult<()> {
    state.reserve(LoginStage::UpdatingSession)?;
    let result = async {
        // 手动添加的 Token 可能还没有 UID，沿用正常的账号识别流程。
        if settings::session_owner(&id)?.is_none() {
            online::client(&online_state)?.self_user().await?;
        }
        let uid = settings::session_owner(&id)?
            .ok_or_else(|| AppError::invalid("无法确认当前账号，请先在设置中检查账号"))?;
        let url = WEB_SIGN_IN_URL.parse().map_err(|_| AppError::internal("网页登录地址无效"))?;
        let window = WebviewWindowBuilder::new(&app, "pixiv-session", WebviewUrl::External(url))
            .incognito(true)
            .title(format!("更新网页会话 · 请登录 Pixiv UID {uid}"))
            .inner_size(520.0, 760.0)
            .center()
            .build()
            .map_err(|_| AppError::internal("无法打开 Pixiv 网页登录窗口"))?;
        let result = wait_for_web_session(&window, uid, WEB_SIGN_IN_WAIT).await
            .and_then(|value| value.ok_or_else(|| AppError::new("SESSION_TIMEOUT", "网页登录超时，未更新网页会话")))
            .and_then(|session| settings::update_web_session(&id, uid, &session));
        let _ = window.close();
        result
    }.await;
    state.reset();
    result
}

/// 处理导航目标：只认 Pixiv 的 HTTPS 回调，其余 URL 放行。
fn handle_callback(app: &AppHandle, url: &Url) {
    if !is_callback_url(url) {
        return;
    }

    let Some(verifier) = app.state::<WebLoginState>().begin_finish() else {
        return;
    };
    let code = callback_code(url);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = match code {
            Some(code) => finish_login(&app, &code, &verifier).await,
            None => Err(AppError::invalid("Pixiv 回调缺少 code，请重新登录")),
        };
        let result = result.unwrap_or_else(|error| WebLoginResult {
            ok: false,
            message: error.message,
            has_web_session: false,
        });
        close_login_window(&app);
        app.state::<WebLoginState>().reset();
        let _ = app.emit(WEB_LOGIN_EVENT, result);
    });
}

/// 回调必须是 Pixiv 自己的 HTTPS 地址：精确比域名，避免
/// `app-api.pixiv.net.evil.com` 这类后缀伪装。
fn is_callback_url(url: &Url) -> bool {
    url.scheme() == "https" && url.domain() == Some(CALLBACK_DOMAIN) && url.path() == CALLBACK_PATH
}

/// 取出非空的 `code`，没有就返回 None。
fn callback_code(url: &Url) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty())
}

async fn finish_login(app: &AppHandle, code: &str, verifier: &str) -> AppResult<WebLoginResult> {
    let tokens = pixiv::PixivClient::exchange_auth_code(code, verifier).await?;
    let web_session = match (app.get_webview_window(LOGIN_WINDOW_LABEL), tokens.user_id) {
        (Some(window), Some(user_id)) if user_id > 0 => capture_web_session(&window, user_id).await,
        _ => None,
    };
    let has_web_session = settings::save_web_login(
        &tokens.refresh_token,
        web_session.as_deref(),
        tokens.user_id,
        tokens.name.as_deref(),
    )
    .map_err(|error| AppError::internal(format!("登录成功，但保存凭据失败：{}", error.message)))?;

    if let Some(client) = app.try_state::<online::OnlineClient>() {
        online::reset_client(&client);
    }

    let name = tokens
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map(|name| format!("（{name}）"))
        .unwrap_or_default();
    let id = tokens
        .user_id
        .map(|id| format!(" ID {id}"))
        .unwrap_or_default();
    let status = if web_session.is_some() {
        "已保存 Token 和网页会话。"
    } else if has_web_session {
        "已更新 Token，网页会话未更新。已保留原会话，可点击「更新网页会话」重试。"
    } else {
        "已保存 Token。要使用 R18 发现，请点击「更新网页会话」。"
    };
    let identity = tokens.user_id.filter(|id| *id > 0).map(|id| (id, tokens.name));
    let subscription_status = match tokio::time::timeout(
        Duration::from_secs(8),
        browse::ensure_self_subscription(app, identity),
    ).await {
        Ok(Ok(())) => "已加入收藏订阅。",
        _ => "自动添加收藏订阅失败，可在收藏订阅中按 Pixiv UID 添加。",
    };
    Ok(WebLoginResult {
        ok: true,
        message: format!("Pixiv 登录成功{name}{id}。{status}{subscription_status}"),
        has_web_session,
    })
}

fn close_login_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = window.close();
    }
}

async fn capture_web_session(window: &WebviewWindow, user_id: i64) -> Option<String> {
    if let Some(session) = wait_for_web_session(window, user_id, CALLBACK_SESSION_WAIT).await.ok()? {
        return Some(session);
    }

    // App 授权可能只下发 Token。打开 Pixiv 官方网页登录以建立发现接口所用的会话。
    let _ = window.set_title("登录 Pixiv 网页 · 请使用同一账号");
    window.navigate(WEB_SIGN_IN_URL.parse().ok()?).ok()?;
    wait_for_web_session(window, user_id, WEB_SIGN_IN_WAIT).await.ok().flatten()
}

async fn wait_for_web_session(
    window: &WebviewWindow,
    user_id: i64,
    wait: Duration,
) -> AppResult<Option<String>> {
    let url: Url = pixiv::DISCOVERY_URL.parse().map_err(|_| AppError::internal("发现地址无效"))?;
    let deadline = Instant::now() + wait;
    loop {
        let view = window.clone();
        let url = url.clone();
        let cookies = tauri::async_runtime::spawn_blocking(move || view.cookies_for_url(url))
            .await
            .map_err(|_| AppError::internal("读取网页登录状态失败"))?;
        if window.app_handle().get_webview_window(window.label()).is_none() {
            return Err(AppError::new("CANCELLED", "登录窗口已关闭，未更新网页会话"));
        }
        let cookies = cookies.map_err(|_| AppError::internal("无法读取网页登录状态，请重试"))?;
        let sessions = cookies.iter()
            .filter(|cookie| cookie.name() == "PHPSESSID")
            .map(|cookie| cookie.value());
        if let Some(session) = matching_web_session(sessions, user_id)? {
            return Ok(Some(session.to_owned()));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(SESSION_POLL).await;
    }
}

fn matching_web_session<'a>(
    sessions: impl IntoIterator<Item = &'a str>,
    user_id: i64,
) -> AppResult<Option<&'a str>> {
    let mut other = false;
    for session in sessions {
        if let Some(owner) = pixiv::web_session_user_id(session) {
            if owner == user_id {
                return Ok(Some(session));
            }
            other = true;
        }
    }
    if other {
        return Err(AppError::invalid("网页登录账号不匹配，请使用当前 Pixiv 账号重新登录"));
    }
    Ok(None)
}

fn pkce_pair() -> AppResult<(String, String)> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| AppError::internal(format!("生成 PKCE 随机数失败：{error}")))?;
    let verifier = base64_url(&bytes);
    let challenge = base64_url(&Sha256::digest(verifier.as_bytes()));
    Ok((verifier, challenge))
}

/// 标准 base64url（RFC 4648，无 padding），用于 PKCE verifier/challenge。
fn base64_url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4 + 2) / 3);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        out.push(TABLE[((b0 >> 2) & 0x3F) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_update_and_account_login_are_mutually_exclusive() {
        let state = WebLoginState::default();
        state.reserve(LoginStage::UpdatingSession).unwrap();
        assert!(state.start("verifier".into()).is_err());
        assert!(!state.cancel_callback());
        state.reset();
        state.start("verifier".into()).unwrap();
        assert!(state.reserve(LoginStage::UpdatingSession).is_err());
    }

    #[test]
    fn only_accepts_a_session_for_the_expected_owner() {
        let sessions = ["anonymous", "41_other", "42_", "42_new"];
        assert_eq!(matching_web_session(sessions, 42).unwrap(), Some(sessions[3]));
        assert!(matching_web_session(sessions, 43).is_err());
        assert_eq!(matching_web_session(["anonymous", "42_"], 42).unwrap(), None);
    }

    #[test]
    fn login_cannot_restart_while_the_callback_is_finishing() {
        let state = WebLoginState::default();
        state.start("fixture-verifier".into()).unwrap();
        assert_eq!(state.begin_finish().as_deref(), Some("fixture-verifier"));
        assert!(state.begin_finish().is_none());
        assert!(!state.cancel_callback());
        assert!(state.start("another-verifier".into()).is_err());
        state.reset();
        state.start("another-verifier".into()).unwrap();
        assert!(state.cancel_callback());
        assert!(state.begin_finish().is_none());
    }

    #[test]
    fn base64_url_matches_known_vectors() {
        assert_eq!(base64_url(b""), "");
        assert_eq!(base64_url(b"f"), "Zg");
        assert_eq!(base64_url(b"fo"), "Zm8");
        assert_eq!(base64_url(b"foo"), "Zm9v");
        assert_eq!(base64_url(&[0xFF, 0x00, 0xFE]), "_wD-");
    }

    #[test]
    fn callback_requires_https_exact_domain_and_path() {
        let good =
            Url::parse("https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback?code=x").unwrap();
        assert!(is_callback_url(&good));

        // 非 https
        let insecure =
            Url::parse("http://app-api.pixiv.net/web/v1/users/auth/pixiv/callback?code=x").unwrap();
        assert!(!is_callback_url(&insecure));

        // 后缀伪装域名不能通过
        let lookalike =
            Url::parse("https://app-api.pixiv.net.evil.com/web/v1/users/auth/pixiv/callback?code=x")
                .unwrap();
        assert!(!is_callback_url(&lookalike));

        // 路径不一致
        let other = Url::parse("https://app-api.pixiv.net/web/v1/login").unwrap();
        assert!(!is_callback_url(&other));
    }

    #[test]
    fn callback_requires_non_empty_code() {
        let with_code =
            Url::parse("https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback?code=abc")
                .unwrap();
        assert_eq!(callback_code(&with_code).as_deref(), Some("abc"));

        let empty =
            Url::parse("https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback?code=").unwrap();
        assert!(callback_code(&empty).is_none());

        let missing =
            Url::parse("https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback?state=x").unwrap();
        assert!(callback_code(&missing).is_none());
    }
}
