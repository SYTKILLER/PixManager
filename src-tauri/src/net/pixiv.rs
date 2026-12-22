use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::commands::settings;
use crate::error::{AppError, AppResult};

const OAUTH_URL: &str = "https://oauth.secure.pixiv.net/auth/token";
const API_BASE: &str = "https://app-api.pixiv.net";
pub(crate) const DISCOVERY_URL: &str = "https://www.pixiv.net/ajax/discovery/artworks";
const DISCOVERY_BATCH_PREFIX: &str = "discovery-batch:";
/// Pixiv App API 的 PKCE 登录回调；网页登录窗口拦截这个地址拿 code。
pub const AUTH_CALLBACK_URL: &str = "https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback";
/// 与 pixivpy 3.7.5 一致的 App OAuth client。
/// 少写 `DbtuzpyT` 后缀会直接 918「不正なOAuthクライアントです」。
const CLIENT_ID: &str = "MOBrBDS8blbauoSck0ZfDbtuzpyT";
const CLIENT_SECRET: &str = "lsACyCD94FhDUtGTXi3QzcFE2uU1hqtDaKeqrdwj";
/// Pixiv 用它对客户端时间戳做签名校验
const HASH_SECRET: &str = "28c1fdd170a5204386cb1313c7077b34f83e4aaf4aa829ce78c231e05b0bae2c";
/// 官方 Android 客户端指纹。`filter=for_android` 必须配 Android UA，
/// 混用 iOS UA 和 Android 过滤策略会被当成异常客户端。
const USER_AGENT: &str = "PixivAndroidApp/5.0.166 (Android 13; Pixel 7)";
const APP_OS: &str = "Android";
const APP_OS_VERSION: &str = "Android 13";
const APP_VERSION: &str = "5.0.166";
/// 网页 ajax（discovery）用浏览器 UA，和 App UA 混用会被网页侧拦
const WEB_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// 图片重试上限：指数退避 + jitter，4 次足够覆盖瞬时抖动
const MAX_IMAGE_ATTEMPTS: usize = 4;
/// JSON 接口重试上限（含首次）：瞬时抖动和 5xx 各给两次机会。
/// 再往上加只会让「真被墙」时的等待变得不可接受。
const MAX_API_ATTEMPTS: usize = 3;
/// 启动时换票可能比网络/代理就绪更早，单独给 OAuth 多一次重试机会。
const MAX_AUTH_ATTEMPTS: usize = 4;
/// 单张图片的读取超时（原图可达 20MB，比 JSON 接口宽松）
const IMAGE_TIMEOUT: Duration = Duration::from_secs(120);
/// 在线列表图片的并发。
///
/// 实测代理带宽只有 ~90 KB/s 时，8 路比 2 路更慢（多出来的 TLS 握手把带宽吃掉了），
/// 4 路是兼顾「宽带下够快」与「窄带下不排队」的折中值。
const ONLINE_IMAGE_CONCURRENCY: usize = 4;
/// access_token 名义有效期 1 小时，提前 5 分钟换新
const TOKEN_MARGIN: u64 = 300;
/// 在线接口缓存条数上限。列表页数据不宝贵，超了直接清空重来。
const API_CACHE_LIMIT: usize = 80;

struct CachedBody {
    body: Value,
    until: Instant,
}

/// 按端点给缓存 TTL：列表类短、详情类长。
/// 推荐/关注变化快，给 2 分钟；搜索/排行 5 分钟；详情 10 分钟。
fn cache_ttl(url: &str) -> Duration {
    if url.contains("/v1/illust/detail") {
        Duration::from_secs(600)
    } else if url.contains("/v1/user/follow/detail") {
        // 关注状态会变：只缓存半分钟，关注/取关后还有显式失效
        Duration::from_secs(30)
    } else if url.contains("/v1/user/detail") {
        // 关注状态会变：缓存太久会让作者页一直显示「未关注」
        Duration::from_secs(120)
    } else if url.contains("/illust/comments") {
        // 点赞状态与新增评论变化快：短缓存，发评论后还有显式失效
        Duration::from_secs(60)
    } else if url.contains("/v1/illust/ranking")
        || url.contains("/v1/user/illusts")
        || url.contains("/v1/search/illust")
    {
        Duration::from_secs(300)
    } else if url.contains("/v1/illust/recommended")
        || url.contains("/v2/illust/follow")
        || url.contains("/v1/user/bookmarks/illust")
    {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(180)
    }
}

fn parse_bookmark_page(body: &Value) -> AppResult<(Vec<BookmarkIllust>, Option<String>)> {
    if body.get("error").is_some_and(|error| !error.is_null()) {
        return Err(AppError::internal("Pixiv 收藏接口返回了错误响应"));
    }
    let items = body.get("illusts").and_then(Value::as_array)
        .ok_or_else(|| AppError::internal("Pixiv 收藏响应缺少有效的作品列表（illusts）"))?;
    let illusts = items.iter().map(|item| {
        let pixiv_id = item.get("id").and_then(Value::as_i64).filter(|id| *id > 0)
            .ok_or_else(|| AppError::internal("Pixiv 收藏响应包含无效的作品 ID"))?;
        Ok(BookmarkIllust {
            pixiv_id,
            title: item.get("title").and_then(Value::as_str).unwrap_or_default().to_string(),
            author_name: item.pointer("/user/name").and_then(Value::as_str).unwrap_or_default().to_string(),
            page_count: item.get("page_count").and_then(Value::as_i64).filter(|count| *count > 0).unwrap_or(1),
        })
    }).collect::<AppResult<Vec<_>>>()?;
    let next = match body.get("next_url") {
        None | Some(Value::Null) => None,
        Some(Value::String(url)) if url.is_empty() => None,
        Some(Value::String(url)) => Some(url.clone()),
        _ => return Err(AppError::internal("Pixiv 收藏响应包含无效的分页游标")),
    };
    Ok((illusts, next))
}

#[cfg(test)]
#[test]
fn bookmark_response_distinguishes_empty_pages_from_invalid_data() {
    let (items, cursor) = parse_bookmark_page(&serde_json::json!({
        "illusts": [], "next_url": "https://app-api.pixiv.net/v1/user/bookmarks/illust?offset=30"
    })).unwrap();
    assert!(items.is_empty());
    assert!(cursor.is_some());
    for response in [
        serde_json::json!({}),
        serde_json::json!({"illusts": {}}),
        serde_json::json!({"illusts": [{"title": "missing ID"}]}),
        serde_json::json!({"illusts": [], "next_url": 1}),
        serde_json::json!({"illusts": [], "error": {"message": "unavailable"}}),
    ] {
        assert!(parse_bookmark_page(&response).is_err());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IllustTag {
    pub name: String,
    pub translated_name: Option<String>,
}

/// `/v1/illust/detail` 里同步需要的字段，字段语义照旧项目 `_parse_illust`。
#[derive(Debug, Clone, Serialize)]
pub struct IllustData {
    pub pixiv_id: i64,
    pub title: String,
    pub description: String,
    pub author_id: i64,
    pub author_name: String,
    pub author_avatar: Option<String>,
    pub create_date: Option<String>,
    pub page_count: i64,
    /// Pixiv 的 `visible`：false = 已删除或非公开，图片地址会返回 limit_unknown 占位图
    pub visible: bool,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Pixiv：1 = 非 AI，2 = AI。缺失按 1 处理，避免误标
    pub ai_type: i64,
    pub tags: Vec<IllustTag>,
    pub image_urls: Vec<String>,
    /// Pixiv 动图（ugoira）：静态首帧不能直接用，要走 zip + 帧合成 GIF
    pub is_ugoira: bool,
}

#[derive(Debug, Clone)]
pub struct UgoiraFrame {
    pub file: String,
    pub delay: u64,
}

#[derive(Debug, Clone)]
pub struct UgoiraMeta {
    pub zip_url: String,
    pub frames: Vec<UgoiraFrame>,
}

/// 收藏列表里的一项（只取下载/入库需要的字段，原图 URL 靠 detail 另取）。
#[derive(Debug, Clone, Serialize)]
pub struct BookmarkIllust {
    pub pixiv_id: i64,
    pub title: String,
    pub author_name: String,
    pub page_count: i64,
}

struct CachedToken {
    access_token: String,
    expires_at: Instant,
    /// 换票响应里的 `response.user`：用来确认「当前登录的是谁」
    user_id: Option<i64>,
    user_name: Option<String>,
}

/// 网页 PKCE 登录换回来的凭据。
#[derive(Debug, Clone)]
pub struct WebLoginTokens {
    pub refresh_token: String,
    pub user_id: Option<i64>,
    pub name: Option<String>,
}

/// Pixiv 的网页会话值以账号 ID 开头，后面是下划线和会话凭据。
pub(crate) fn web_session_user_id(session: &str) -> Option<i64> {
    let (id, credential) = session.split_once('_')?;
    if credential.is_empty() || credential.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return None;
    }
    id.parse::<i64>().ok().filter(|id| *id > 0)
}

pub struct PixivClient {
    http: reqwest::Client,
    /// Pixiv 每次换票都可能下发新的 refresh token，必须写回设置，
    /// 否则旧 token 被轮换掉以后整个客户端会突然全部失效。
    refresh_token: Mutex<String>,
    mirror: Option<String>,
    token: Mutex<Option<CachedToken>>,
    /// 换票串行化：启动时多个在线请求会同时触发换票，
    /// 避免并发刷新互相吊销 refresh token。
    token_refresh: tokio::sync::Mutex<()>,
    /// 最近一次换票响应的字段结构（不含值），识别账号失败时用来定位
    auth_shape: Mutex<Option<AuthShape>>,
    /// 图片下载并发上限（设置 `image_concurrency`，默认 2）
    image_permits: Arc<Semaphore>,
    /// 在线浏览图片的并发：和下载队列分开，刷列表不该被订阅下载排队。
    /// 数值见 `ONLINE_IMAGE_CONCURRENCY` 的说明。
    online_permits: Arc<Semaphore>,
    /// API 节流：保存「下一次允许发起请求的时刻」，串行调用不会挤在一起
    api_gate: Mutex<Instant>,
    api_interval: Duration,
    /// 在线浏览的 API 间隔：比同步保守，避免连续拉列表被打
    online_interval: Duration,
    /// 风控冷却：429 之后到此刻之前不再发任何 API 请求
    cooldown: Mutex<Option<Instant>>,
    /// 在线接口的短期缓存：同一列表反复切回来不必重新请求
    api_cache: Mutex<std::collections::HashMap<String, CachedBody>>,
    /// 缓存代数：清缓存后，清缓存之前发出的在途响应不能回填，否则手动刷新仍会读到旧数据
    cache_epoch: AtomicU64,
    /// 连续被限流的次数：0–4，用于自动放慢请求
    rate_penalty: Mutex<u32>,
}

/// 换票响应的骨架，只记录字段名与是否存在，便于排查「为什么没有 user」。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AuthShape {
    pub has_response: bool,
    pub response_keys: Vec<String>,
    pub has_user: bool,
    pub user_keys: Vec<String>,
    /// `user.id` 的类型（`number` / `string` / 缺失）
    pub user_id_kind: String,
}

impl PixivClient {
    /// 按设置里的连接模式与 token 建客户端。
    pub fn from_settings() -> AppResult<Self> {
        let settings = settings::view()?;
        let refresh_token = settings::refresh_token()?.unwrap_or_default();
        let http = build_http(&settings.mode, settings.proxy.as_deref())?;
        Ok(Self::with_http(
            http,
            refresh_token,
            settings.image_mirror,
            settings.image_concurrency.clamp(1, 8) as usize,
            Duration::from_millis(settings.sync_delay_ms as u64),
            Duration::from_millis(settings.online_api_delay_ms as u64),
        ))
    }

    fn with_http(
        http: reqwest::Client,
        refresh_token: String,
        mirror: Option<String>,
        concurrency: usize,
        api_interval: Duration,
        online_interval: Duration,
    ) -> Self {
        Self {
            http,
            refresh_token: Mutex::new(refresh_token),
            mirror,
            token: Mutex::new(None),
            token_refresh: tokio::sync::Mutex::new(()),
            auth_shape: Mutex::new(None),
            image_permits: Arc::new(Semaphore::new(concurrency)),
            online_permits: Arc::new(Semaphore::new(ONLINE_IMAGE_CONCURRENCY)),
            api_gate: Mutex::new(Instant::now()),
            api_interval,
            online_interval,
            cooldown: Mutex::new(None),
            api_cache: Mutex::new(std::collections::HashMap::new()),
            cache_epoch: AtomicU64::new(0),
            rate_penalty: Mutex::new(0),
        }
    }

    /// 用 PKCE 登录回调里的 `code` 换 refresh token。
    ///
    /// 这条链路是 Pixiv App 的网页登录流程：WebView 打开
    /// `https://app-api.pixiv.net/web/v1/login`，登录成功后回调带 `code`；
    /// 这里用 code + code_verifier 换回长期 refresh token。
    pub async fn exchange_auth_code(
        code: &str,
        code_verifier: &str,
    ) -> AppResult<WebLoginTokens> {
        let settings = settings::view()?;
        let http = build_http(&settings.mode, settings.proxy.as_deref())?;
        let response = send_oauth(
            &http,
            &[
                ("client_id", CLIENT_ID),
                ("client_secret", CLIENT_SECRET),
                ("code", code),
                ("code_verifier", code_verifier),
                ("grant_type", "authorization_code"),
                ("include_policy", "true"),
                ("redirect_uri", AUTH_CALLBACK_URL),
            ],
            true,
        )
        .await?;

        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let reason = body
                .pointer("/error/message")
                .or_else(|| body.get("message"))
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("未知原因");
            return Err(AppError::new(
                "AUTH",
                format!("Pixiv 网页登录换票失败（HTTP {}）：{reason}", status.as_u16()),
            ));
        }

        let read_str = |key: &str| {
            body.get(key)
                .or_else(|| body.pointer(&format!("/response/{key}")))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let refresh_token = read_str("refresh_token")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AppError::new("AUTH", "网页登录响应里没有 refresh_token"))?;
        let user = body.get("user").or_else(|| body.pointer("/response/user"));
        let user_id = user
            .and_then(|value| value.get("id"))
            .and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str()?.trim().parse::<i64>().ok())
            });
        let name = user
            .and_then(|value| value.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string);

        Ok(WebLoginTokens {
            refresh_token,
            user_id,
            name,
        })
    }

    /// 被限流一次就多等一个基础间隔，最多放大到 5 倍。
    fn note_rate_limited(&self) {
        if let Ok(mut guard) = self.rate_penalty.lock() {
            *guard = (*guard + 1).min(4);
        }
    }

    /// 请求成功后立刻恢复原速。
    fn note_success(&self) {
        if let Ok(mut guard) = self.rate_penalty.lock() {
            *guard = 0;
        }
    }

    fn current_interval(&self, base: Duration) -> Duration {
        let penalty = self
            .rate_penalty
            .lock()
            .map(|guard| (*guard).min(4))
            .unwrap_or(0);
        base * (1 + penalty)
    }

    /// 被 429 打回后进入冷却：这期间所有 API 请求直接失败，
    /// 不再一条条重试——越试风控越严。
    fn note_blocked(&self, seconds: u64) {
        if let Ok(mut guard) = self.cooldown.lock() {
            let until = Instant::now() + Duration::from_secs(seconds);
            *guard = Some(match *guard {
                Some(current) if current > until => current,
                _ => until,
            });
        }
    }

    fn cooldown_left(&self) -> Option<Duration> {
        let guard = self.cooldown.lock().ok()?;
        let until = (*guard)?;
        let left = until.saturating_duration_since(Instant::now());
        (left > Duration::ZERO).then_some(left)
    }

    /// 在线写操作（关注/收藏）前的冷却检查：429 后继续 POST 只会把风控拖得更久。
    fn ensure_online_ready(&self) -> AppResult<()> {
        if let Some(left) = self.cooldown_left() {
            return Err(AppError::internal(format!(
                "Pixiv 风控冷却中，请 {} 秒后再试",
                left.as_secs().max(1)
            )));
        }
        Ok(())
    }

    /// API 节流：先预约下一次允许时刻再睡眠，多任务共用同一个客户端时不会叠加等待。
    async fn throttle_api(&self) {
        self.throttle_for(self.api_interval).await;
    }

    /// 在线浏览用的节流：间隔更长，和同步请求分开算。
    async fn throttle_online(&self) {
        self.throttle_for(self.online_interval).await;
    }

    async fn throttle_for(&self, interval: Duration) {
        let wait = {
            let Ok(mut guard) = self.api_gate.lock() else {
                return;
            };
            let now = Instant::now();
            let wait = guard.saturating_duration_since(now);
            *guard = now + wait + self.current_interval(interval);
            wait
        };
        if wait > Duration::ZERO {
            tokio::time::sleep(wait).await;
        }
    }

    /// 当前 refresh token（去掉首尾空白）；空串表示没配置。
    fn refresh_token_value(&self) -> String {
        self.refresh_token
            .lock()
            .map(|guard| guard.trim().to_string())
            .unwrap_or_default()
    }

    /// 丢掉缓存的 access_token：401 之后必须先换票再重试，
    /// 否则拿的还是那张已经失效的票。
    fn invalidate_token(&self) {
        if let Ok(mut guard) = self.token.lock() {
            *guard = None;
        }
    }

    /// 拿 access_token，命中缓存就不发请求。
    async fn access_token(&self) -> AppResult<String> {
        if let Ok(guard) = self.token.lock() {
            if let Some(cached) = guard.as_ref() {
                if cached.expires_at > Instant::now() {
                    return Ok(cached.access_token.clone());
                }
            }
        }

        // 同一时刻只允许一个任务换票：启动时列表、图片、账号等请求
        // 可能并发进入；并发 refresh 会让 Pixiv 轮换掉的旧 token 互相打架。
        let _refresh_guard = self.token_refresh.lock().await;
        if let Ok(guard) = self.token.lock() {
            if let Some(cached) = guard.as_ref() {
                if cached.expires_at > Instant::now() {
                    return Ok(cached.access_token.clone());
                }
            }
        }

        let refresh_token = self.refresh_token_value();
        if refresh_token.is_empty() {
            return Err(AppError::invalid(
                "还没有填写 Pixiv Refresh Token（设置 → 网络）",
            ));
        }

        let response = send_oauth(
            &self.http,
            &[
                ("get_secure_url", "1"),
                ("client_id", CLIENT_ID),
                ("client_secret", CLIENT_SECRET),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token.as_str()),
            ],
            false,
        )
        .await?;

        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);

        if !status.is_success() {
            let reason = body
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| body.get("error").and_then(Value::as_str))
                .unwrap_or("未知原因");
            return Err(AppError::new(
                "AUTH",
                format!("Pixiv 认证失败（HTTP {}）：{reason}", status.as_u16()),
            ));
        }

        let access_token = body
            .pointer("/response/access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::new("AUTH", "认证响应里没有 access_token"))?
            .to_string();
        let expires_in = body
            .pointer("/response/expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        // 换票响应带 `response.user`：顺手记住当前账号，用于识别「我的私密收藏」。
        // 同时记下响应骨架，万一没有 user 也能在诊断里说清缺了什么。
        let shape = auth_shape_of(&body);
        let user_id = body.pointer("/response/user/id").and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str()?.trim().parse::<i64>().ok())
        });
        let user_name = body
            .pointer("/response/user/name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        if let Ok(mut guard) = self.auth_shape.lock() {
            *guard = Some(shape);
        }

        let rotated = body
            .pointer("/response/refresh_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != refresh_token);
        if settings::record_account_refresh(&refresh_token, rotated, user_id).unwrap_or(false) {
            if let (Some(rotated), Ok(mut guard)) = (rotated, self.refresh_token.lock()) {
                *guard = rotated.to_owned();
            }
        }

        if let Ok(mut guard) = self.token.lock() {
            *guard = Some(CachedToken {
                access_token: access_token.clone(),
                expires_at: Instant::now()
                    + Duration::from_secs(expires_in.saturating_sub(TOKEN_MARGIN).max(60)),
                user_id,
                user_name,
            });
        }
        Ok(access_token)
    }

    /// 当前 refresh token 对应的账号。换票响应里的 `response.user` 就是自己。
    pub async fn self_user(&self) -> AppResult<(i64, Option<String>)> {
        if let Some(user) = self.cached_self_user() {
            return Ok(user);
        }
        self.access_token().await?;
        self.cached_self_user().ok_or_else(|| {
            AppError::new(
                "AUTH",
                "无法识别当前登录的 Pixiv 账号：换票响应里没有 response.user，请在设置里重新保存 Refresh Token",
            )
        })
    }

    /// 最近一次换票响应的字段结构，用于诊断「为什么没有 user」。
    pub fn auth_shape(&self) -> Option<AuthShape> {
        self.auth_shape.lock().ok().and_then(|guard| guard.clone())
    }

    fn cached_self_user(&self) -> Option<(i64, Option<String>)> {
        let guard = self.token.lock().ok()?;
        let cached = guard.as_ref()?;
        Some((cached.user_id?, cached.user_name.clone()))
    }

    /// 拉作品详情并转成同步用的结构。
    pub async fn illust_detail(&self, pixiv_id: i64) -> AppResult<IllustData> {
        self.throttle_api().await;
        let token = self.access_token().await?;

        let response = stamp(self.http.get(format!("{API_BASE}/v1/illust/detail")))
            .query(&[("illust_id", pixiv_id)])
            .bearer_auth(token)
            .send()
            .await
            .map_err(|error| AppError::internal(format!("请求作品详情失败：{error}")))?;

        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(AppError::new(
                "AUTH",
                "Pixiv 认证失效，请在设置里更新 Refresh Token",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(AppError::not_found("作品在 Pixiv 上不存在或已删除"));
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            self.note_rate_limited();
            return Err(AppError::internal("Pixiv 接口限流（HTTP 429），已自动降速"));
        }
        if !status.is_success() {
            return Err(AppError::internal(format!(
                "Pixiv 返回 HTTP {}",
                status.as_u16()
            )));
        }

        let body: Value = response
            .json()
            .await
            .map_err(|error| AppError::internal(format!("作品详情响应无法解析：{error}")))?;

        if body.get("error").is_some() {
            return Err(AppError::internal(format!(
                "Pixiv 返回错误：{}",
                body.get("error").map(Value::to_string).unwrap_or_default()
            )));
        }

        let illust = body
            .get("illust")
            .ok_or_else(|| AppError::not_found("Pixiv 返回的作品数据为空"))?;
        Ok(parse_illust(illust))
    }

    /// 取用户收藏列表的一页。`restrict` 传 `public` / `private`；
    /// private 只对 token 所属账号自己有效（读别人的会 404）。
    pub async fn user_bookmarks(
        &self,
        user_id: i64,
        restrict: &str,
        next_url: Option<&str>,
    ) -> AppResult<(Vec<BookmarkIllust>, Option<String>)> {
        self.throttle_api().await;
        let token = self.access_token().await?;
        let url = next_url
            .map(str::to_string)
            .unwrap_or_else(|| format!("{API_BASE}/v1/user/bookmarks/illust"));
        let mut request = stamp(self.http.get(&url)).bearer_auth(token);
        if next_url.is_none() {
            request = request.query(&[
                ("user_id", user_id.to_string()),
                ("restrict", restrict.to_string()),
            ]);
        }

        let response = request
            .send()
            .await
            .map_err(|error| AppError::internal(format!("请求收藏列表失败：{error}")))?;

        let status = response.status();
        if status == reqwest::StatusCode::FORBIDDEN && restrict == "private" {
            return Err(AppError::new(
                "AUTH",
                "私密收藏被拒绝（HTTP 403）：只能读取当前登录账号自己的私密收藏",
            ));
        }
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(AppError::new(
                "AUTH",
                "Pixiv 认证失效，请在设置里更新 Refresh Token",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return if restrict == "private" {
                Err(AppError::not_found(
                    "读不到私密收藏（HTTP 404）：Pixiv 只允许当前登录账号读取自己的私密收藏",
                ))
            } else {
                Err(AppError::not_found("该用户不存在，或收藏列表不是公开的"))
            };
        }
        if !status.is_success() {
            return Err(AppError::internal(format!(
                "Pixiv 返回 HTTP {}",
                status.as_u16()
            )));
        }

        let body: Value = response
            .json()
            .await
            .map_err(|error| AppError::internal(format!("收藏列表响应无法解析：{error}")))?;

        parse_bookmark_page(&body)
    }

    /// 下载一张图片到内存（头像等小文件用）。走镜像替换 + 必须的 Referer。
    ///
    /// 429 按 `Retry-After` 冷却；5xx 与连接重置重试；其它 4xx 视为确定性失败。
    pub async fn fetch_image(&self, url: &str) -> AppResult<Vec<u8>> {
        let _permit = self
            .image_permits
            .acquire()
            .await
            .map_err(|_| AppError::internal("下载并发控制已关闭"))?;
        self.fetch_image_inner(url).await
    }

    /// 在线浏览图片：用独立的高并发额度，不和下载队列抢名额。
    pub async fn fetch_online_image(&self, url: &str) -> AppResult<Vec<u8>> {
        let _permit = self
            .online_permits
            .acquire()
            .await
            .map_err(|_| AppError::internal("在线图片并发控制已关闭"))?;
        self.fetch_image_inner(url).await
    }

    async fn fetch_image_inner(&self, url: &str) -> AppResult<Vec<u8>> {
        let target = apply_mirror(url, self.mirror.as_deref());
        let mut last_error = String::from("未知错误");

        for attempt in 0..MAX_IMAGE_ATTEMPTS {
            let result = self
                .http
                .get(&target)
                .header("Referer", "https://app-api.pixiv.net/")
                .timeout(IMAGE_TIMEOUT)
                .send()
                .await;

            match result {
                Ok(response) if response.status().is_success() => {
                    match response.bytes().await {
                        Ok(bytes) => {
                            self.note_success();
                            return Ok(bytes.to_vec());
                        }
                        Err(error) => last_error = format!("读取响应失败：{error}"),
                    }
                }
                Ok(response) if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                    self.note_rate_limited();
                    let wait = retry_after(&response).unwrap_or_else(|| Duration::from_secs(30));
                    last_error = format!("HTTP 429（冷却 {}s）", wait.as_secs());
                    tokio::time::sleep(wait).await;
                    continue;
                }
                Ok(response) => {
                    let status = response.status();
                    last_error = format!("HTTP {}", status.as_u16());
                    // 403 可能是 Referer/镜像的瞬时异常，留一次重试机会
                    if status.is_client_error() && status != reqwest::StatusCode::FORBIDDEN {
                        break;
                    }
                }
                Err(error) => last_error = format!("{error}"),
            }

            if attempt + 1 < MAX_IMAGE_ATTEMPTS {
                sleep_backoff(attempt).await;
            }
        }

        Err(AppError::internal(format!(
            "下载图片失败（{last_error}）：{target}"
        )))
    }

    /// 流式下载到文件，返回 sha256。
    ///
    /// - 先写 `<dest>.part`，成功后才改名，中断不会留下半张图被扫描入库；
    /// - `.part` 已存在时带 `Range` 续传，网络中断不必从头再下；
    /// - 哈希边下边算，入库时直接用，省掉一次整文件重读；
    /// - 写入前核对响应类型和续传范围，改名前核对实际文件长度。
    pub async fn fetch_image_to(
        &self,
        url: &str,
        dest: &Path,
        cancel: Option<&AtomicBool>,
    ) -> AppResult<String> {
        self.fetch_image_to_with(url, dest, cancel, &self.image_permits, None)
            .await
    }

    /// 回调依次提供落盘位置、完整长度、本次写入量。续传起点不计入网速。
    pub async fn fetch_image_with_progress(
        &self,
        url: &str,
        dest: &Path,
        cancel: &AtomicBool,
        progress: &mut (dyn FnMut(u64, Option<u64>, u64) + Send),
    ) -> AppResult<String> {
        self.fetch_image_to_with(url, dest, Some(cancel), &self.image_permits, Some(progress)).await
    }

    /// 在线动图的 ZIP 也流式落盘，并上报已写入的字节数和完整文件大小。
    pub async fn fetch_online_archive_to(
        &self,
        url: &str,
        dest: &Path,
        progress: &mut (dyn FnMut(u64, Option<u64>) + Send),
    ) -> AppResult<()> {
        self.fetch_image_to_with(url, dest, None, &self.online_permits, Some(&mut |n, total, _| progress(n, total)))
            .await?;
        Ok(())
    }

    async fn fetch_image_to_with(
        &self,
        url: &str,
        dest: &Path,
        cancel: Option<&AtomicBool>,
        permits: &Semaphore,
        mut progress: Option<&mut (dyn FnMut(u64, Option<u64>, u64) + Send)>,
    ) -> AppResult<String> {
        let cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
        if cancelled() {
            return Err(AppError::cancelled());
        }
        let _permit = permits
            .acquire()
            .await
            .map_err(|_| AppError::internal("下载并发控制已关闭"))?;
        let target = apply_mirror(url, self.mirror.as_deref());
        let part = PathBuf::from(format!("{}.part", dest.display()));
        let mut last_error = String::from("未知错误");
        let mut restart = false;

        for attempt in 0..MAX_IMAGE_ATTEMPTS {
            if cancelled() {
                return Err(AppError::cancelled());
            }
            let (have, mut hasher) = if restart {
                (0, Sha256::new())
            } else {
                read_part_state(&part).await.unwrap_or_default()
            };

            let mut request = self
                .http
                .get(&target)
                .header("Referer", "https://app-api.pixiv.net/")
                .header(reqwest::header::ACCEPT_ENCODING, "identity")
                .timeout(IMAGE_TIMEOUT);
            if have > 0 {
                request = request.header("Range", format!("bytes={have}-"));
            }

            let mut response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    last_error = format!("{error}");
                    sleep_cancellable(backoff_duration(attempt), cancel).await?;
                    continue;
                }
            };

            let status = response.status();

            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.note_rate_limited();
                let wait = retry_after(&response).unwrap_or_else(|| Duration::from_secs(30));
                last_error = format!("HTTP 429（冷却 {}s）", wait.as_secs());
                sleep_cancellable(wait, cancel).await?;
                continue;
            }
            let DownloadPlan { offset, total } = match download_plan(
                status,
                response.headers(),
                response.content_length(),
                have,
            ) {
                Ok(plan) => plan,
                Err(error) => {
                    last_error = error;
                    // 416 即使总长相同，也无法证明本地残片正确。下次请求完整文件。
                    if have > 0 && matches!(status.as_u16(), 206 | 416) {
                        restart = true;
                        continue;
                    }
                    if !status.is_server_error() && status != reqwest::StatusCode::FORBIDDEN {
                        break;
                    }
                    sleep_cancellable(backoff_duration(attempt), cancel).await?;
                    continue;
                }
            };
            restart = false;
            if offset == 0 {
                hasher = Sha256::new();
            }

            let mut file = if offset > 0 {
                tokio::fs::OpenOptions::new().append(true).open(&part).await
            } else {
                tokio::fs::File::create(&part).await
            }
            .map_err(AppError::io)?;

            if let Some(report) = progress.as_mut() {
                report(offset, total, 0);
            }
            let mut failure: Option<String> = None;
            let mut written = offset;
            let mut check_prefix = offset == 0;
            loop {
                if cancelled() {
                    let _ = file.sync_all().await;
                    return Err(AppError::cancelled());
                }
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        if check_prefix {
                            check_prefix = !check_download_prefix(&chunk)?;
                        }
                        let next = written.checked_add(chunk.len() as u64);
                        let Some(next) = next.filter(|n| *n <= total.unwrap_or(u64::MAX)) else {
                            failure = Some("下载超过声明的文件大小".into());
                            restart = true;
                            break;
                        };
                        hasher.update(&chunk);
                        if let Err(error) = file.write_all(&chunk).await {
                            failure = Some(format!("写入失败：{error}"));
                            break;
                        }
                        written = next;
                        if let Some(report) = progress.as_mut() {
                            report(written, total, chunk.len() as u64);
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        failure = Some(format!("读取响应失败：{error}"));
                        break;
                    }
                }
            }
            file.flush().await.map_err(AppError::io)?;
            file.sync_all().await.map_err(AppError::io)?;
            let actual = file.metadata().await.map_err(AppError::io)?.len();
            drop(file);

            if let Some(error) = failure {
                last_error = error;
                sleep_cancellable(backoff_duration(attempt), cancel).await?;
                continue;
            }

            if check_prefix || !download_complete(total, written, actual) {
                let expected = total.map_or_else(|| "未知".to_owned(), |n| n.to_string());
                last_error = format!("下载不完整：预期 {expected}，累计 {written}，文件 {actual} 字节");
                restart = check_prefix || actual != written;
                sleep_cancellable(backoff_duration(attempt), cancel).await?;
                continue;
            }
            let candidate = part.clone();
            let archive = dest.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
            let valid = tokio::task::spawn_blocking(move || valid_download(&candidate, archive))
                .await
                .map_err(|_| AppError::internal("校验下载文件失败"))??;
            if !valid {
                if offset > 0 {
                    restart = true;
                    last_error = "续传后的文件格式无效".into();
                    continue;
                }
                return Err(AppError::internal("下载内容不是有效的图片或动图压缩包"));
            }
            if cancelled() {
                return Err(AppError::cancelled());
            }
            let hash = finish_part(&part, dest, hasher)?;
            self.note_success();
            return Ok(hash);
        }

        Err(AppError::internal(format!(
            "下载图片失败（{last_error}）：{target}"
        )))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct DownloadPlan {
    offset: u64,
    total: Option<u64>,
}

// 请求的是 bytes=have-，只接受从该位置一直到文件末尾的单段响应。
fn resume_total(range: &str, have: u64) -> Option<u64> {
    fn decimal(value: &str) -> Option<u64> {
        if !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        value.parse().ok()
    }
    let (unit, range) = range.trim().split_once(' ')?;
    let (span, total) = range.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let total = decimal(total)?;
    (unit.eq_ignore_ascii_case("bytes")
        && have > 0
        && decimal(start)? == have
        && have < total
        && decimal(end)? == total - 1)
        .then_some(total)
}

fn download_plan(
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    length: Option<u64>,
    have: u64,
) -> Result<DownloadPlan, String> {
    use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE};
    use reqwest::StatusCode;

    let plan = match status {
        StatusCode::OK if !headers.contains_key(CONTENT_RANGE) => DownloadPlan {
            offset: 0,
            total: length,
        },
        StatusCode::PARTIAL_CONTENT => {
            let ranges = headers.get_all(CONTENT_RANGE);
            let mut ranges = ranges.iter();
            let total = ranges
                .next()
                .and_then(|value| value.to_str().ok())
                .and_then(|range| resume_total(range, have))
                .ok_or_else(|| format!("无效的续传 Content-Range，期望起点 {have}"))?;
            if ranges.next().is_some() || length.is_some_and(|len| len != total - have) {
                return Err("续传范围重复或与响应长度不符".into());
            }
            DownloadPlan {
                offset: have,
                total: Some(total),
            }
        }
        _ => return Err(format!("HTTP {} 响应无法用于下载", status.as_u16())),
    };
    if length == Some(0) {
        return Err("下载响应为空".into());
    }
    for value in headers.get_all(CONTENT_TYPE).iter() {
        let mime = value
            .to_str()
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if mime.starts_with("text/")
            || mime.starts_with("multipart/")
            || mime.ends_with("json")
            || mime.ends_with("xml")
        {
            return Err(format!("下载响应类型异常：{mime}"));
        }
    }
    Ok(plan)
}

// 代理可能用 200 和二进制 MIME 返回错误页。只检查文件开头，不检查续传段的首字节。
fn check_download_prefix(bytes: &[u8]) -> AppResult<bool> {
    match bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) {
        Some(b'<' | b'{' | b'[') => Err(AppError::internal("下载响应疑似 HTML/XML 或 JSON 错误页")),
        Some(_) => Ok(true),
        None => Ok(false),
    }
}

fn download_complete(total: Option<u64>, written: u64, actual: u64) -> bool {
    written > 0 && actual == written && total.unwrap_or(written) == written
}

/// 读 `.part` 已有内容的长度与哈希；不存在或为空返回 None。
async fn read_part_state(part: &Path) -> Option<(u64, Sha256)> {
    let meta = tokio::fs::metadata(part).await.ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let path = part.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        let mut file = std::fs::File::open(&path).ok()?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut total = 0u64;
        let mut valid_prefix = false;
        loop {
            let read = file.read(&mut buffer).ok()?;
            if read == 0 {
                break;
            }
            valid_prefix = valid_prefix || check_download_prefix(&buffer[..read]).ok()?;
            hasher.update(&buffer[..read]);
            total += read as u64;
        }
        valid_prefix.then_some((total, hasher))
    })
    .await
    .ok()
    .flatten()
}

/// 只解析图片尺寸或 ZIP 中央目录，避免将大图完整解码到内存。
fn valid_download(path: &Path, archive: bool) -> AppResult<bool> {
    let file = std::fs::File::open(path)?;
    if archive {
        return Ok(zip::ZipArchive::new(file).is_ok_and(|zip| !zip.is_empty()));
    }
    let reader = image::ImageReader::new(std::io::BufReader::new(file)).with_guessed_format()?;
    Ok(reader.into_dimensions().is_ok_and(|(w, h)| w > 0 && h > 0))
}

/// 同目录改名，不提前删除已有成品，避免改名失败时丢失原文件。
fn finish_part(part: &Path, dest: &Path, hasher: Sha256) -> AppResult<String> {
    std::fs::rename(part, dest).map_err(AppError::io)?;
    Ok(format!("{:x}", hasher.finalize()))
}

async fn send_oauth(
    http: &reqwest::Client,
    form: &[(&str, &str)],
    single_use: bool,
) -> AppResult<reqwest::Response> {
    let mut attempt = 0;
    loop {
        let error = match stamp(http.post(OAUTH_URL)).form(form).send().await {
            Ok(response) => return Ok(response),
            Err(error) => error,
        };
        // 授权码只能用一次。只有连接尚未建立时，才能确定请求没送达。
        let retry = if single_use {
            error.is_connect()
        } else {
            is_transient(&error)
        };
        if !retry || attempt + 1 >= MAX_AUTH_ATTEMPTS {
            let reason = if error.is_timeout() {
                "请求超时"
            } else if error.is_connect() {
                "无法建立安全连接"
            } else {
                "发送请求失败"
            };
            return Err(AppError::internal(format!(
                "Pixiv 认证服务（oauth.secure.pixiv.net）{reason}。请检查「设置 → 网络」中的连接方式和代理，保存后重试。"
            )));
        }
        sleep_backoff(attempt).await;
        attempt += 1;
    }
}

fn is_transient(error: &reqwest::Error) -> bool {
    error.is_timeout() || error.is_connect() || error.is_request()
}

fn backoff_duration(attempt: usize) -> Duration {
    let base = 500u64.saturating_mul(1u64 << attempt.min(4));
    Duration::from_millis(base + jitter_ms())
}

async fn sleep_backoff(attempt: usize) {
    tokio::time::sleep(backoff_duration(attempt)).await;
}

/// 可取消的等待：取消后 100ms 内返回，避免退避 / 429 冷却把取消拖住。
async fn sleep_cancellable(duration: Duration, cancel: Option<&AtomicBool>) -> AppResult<()> {
    let step = Duration::from_millis(100);
    let mut left = duration;
    while left > Duration::ZERO {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(AppError::cancelled());
        }
        let chunk = left.min(step);
        tokio::time::sleep(chunk).await;
        left -= chunk;
    }
    Ok(())
}

/// 避开 `rand` 依赖：用纳秒低位做 0–250ms 抖动。
fn jitter_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64 % 251)
        .unwrap_or(0)
}

/// 429 的 `Retry-After`（只处理秒数形式，HTTP-date 形式罕见）。
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

impl PixivClient {
    /// 动图的 zip 地址与逐帧延时（App API `/v1/ugoira/metadata`）。
    pub async fn ugoira_metadata(&self, pixiv_id: i64) -> AppResult<UgoiraMeta> {
        self.throttle_api().await;
        let token = self.access_token().await?;
        let response = stamp(self.http.get(format!("{API_BASE}/v1/ugoira/metadata")))
            .query(&[("illust_id", pixiv_id.to_string())])
            .bearer_auth(token)
            .send()
            .await
            .map_err(|error| AppError::internal(format!("请求动图信息失败：{error}")))?;

        if !response.status().is_success() {
            return Err(AppError::internal(format!(
                "动图信息返回 HTTP {}",
                response.status().as_u16()
            )));
        }

        let body: Value = response
            .json()
            .await
            .map_err(|error| AppError::internal(format!("动图信息无法解析：{error}")))?;
        Self::parse_ugoira_metadata(&body)
    }

    pub async fn online_ugoira_metadata(&self, illust_id: i64) -> AppResult<UgoiraMeta> {
        let url = format!("{API_BASE}/v1/ugoira/metadata?illust_id={illust_id}");
        let body = self.api_get_with(&url, self.online_interval).await?;
        Self::parse_ugoira_metadata(&body)
    }

    fn parse_ugoira_metadata(body: &Value) -> AppResult<UgoiraMeta> {
        let meta = body
            .get("ugoira_metadata")
            .ok_or_else(|| AppError::internal("动图信息为空"))?;

        let zip_url = meta
            .pointer("/zip_urls/medium")
            .and_then(Value::as_str)
            .or_else(|| meta.pointer("/zip_urls/original").and_then(Value::as_str))
            .ok_or_else(|| AppError::internal("动图信息里没有 zip 地址"))?;

        let frames = meta
            .get("frames")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(UgoiraFrame {
                            file: item.get("file")?.as_str()?.to_string(),
                            delay: item.get("delay").and_then(Value::as_u64).unwrap_or(30),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(UgoiraMeta {
            zip_url: zip_url.to_string(),
            frames,
        })
    }

    /// `/v1/user/detail` 的响应体。头像、昵称都从这里取。
    async fn user_detail_body(&self, user_id: i64) -> AppResult<Value> {
        self.throttle_online().await;
        let token = self.access_token().await?;
        let response = stamp(self.http.get(format!("{API_BASE}/v1/user/detail")))
            .query(&[("user_id", user_id.to_string())])
            .bearer_auth(token)
            .send()
            .await
            .map_err(|error| AppError::internal(format!("请求作者信息失败：{error}")))?;

        if !response.status().is_success() {
            return Err(AppError::internal(format!(
                "作者信息返回 HTTP {}",
                response.status().as_u16()
            )));
        }

        response
            .json()
            .await
            .map_err(|error| AppError::internal(format!("作者信息无法解析：{error}")))
    }

    /// 和头像共用详情缓存。只有返回的 UID 匹配才显示昵称。
    pub async fn subscription_name(&self, user_id: i64) -> AppResult<Option<String>> {
        let body = self.online_user_detail_body(user_id).await?;
        Ok(matching_user_name(&body, user_id))
    }

    /// 取用户头像地址，复用在线作者详情的短期缓存。
    pub async fn user_avatar_url(&self, user_id: i64) -> AppResult<Option<String>> {
        let body = self.online_user_detail_body(user_id).await?;
        Ok(body
            .pointer("/user/profile_image_urls")
            .and_then(pick_avatar_url)
            .map(str::to_string))
    }

    /// 取用户昵称（收藏订阅列表显示用）。
    pub async fn user_name(&self, user_id: i64) -> AppResult<Option<String>> {
        let body = self.user_detail_body(user_id).await?;
        Ok(body
            .pointer("/user/name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string))
    }
}

fn matching_user_name(body: &Value, user_id: i64) -> Option<String> {
    if body.pointer("/user/id")?.as_i64()? != user_id {
        return None;
    }
    let name = body.pointer("/user/name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// 换票响应里实际出现了什么字段（只记名字，不含值）。
fn auth_shape_of(body: &Value) -> AuthShape {
    let Some(response) = body.get("response").filter(|value| value.is_object()) else {
        return AuthShape {
            has_response: false,
            user_id_kind: "missing".to_string(),
            ..Default::default()
        };
    };

    let response_keys = response
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    let user = response.get("user");
    let user_keys = user
        .and_then(Value::as_object)
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    let user_id_kind = match user.and_then(|value| value.get("id")) {
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Null) | None => "missing",
        Some(_) => "other",
    }
    .to_string();

    AuthShape {
        has_response: true,
        response_keys,
        has_user: user.is_some(),
        user_keys,
        user_id_kind,
    }
}

/// 图片镜像：只替换 Pixiv 官方图片主机，保留路径与查询串。
/// 官方客户端的请求指纹：(x-client-time, x-client-hash)。
///
/// Pixiv 用 `md5(time + salt)` 校验客户端时间。OAuth 不带直接失败，
/// App API 不带也能通，但风控评分会明显更高。
fn client_stamp() -> (String, String) {
    let time = utc_now_iso();
    let mut hasher = Md5::new();
    hasher.update(format!("{time}{HASH_SECRET}"));
    (time, format!("{:x}", hasher.finalize()))
}

/// 给请求盖上 App 头。API 与 OAuth 共用同一套指纹，
/// 避免「UA 是 Android、头是 iOS」或「只有换票带头」这种半截伪装。
fn stamp(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let (time, hash) = client_stamp();
    request
        .header("X-Client-Time", time)
        .header("X-Client-Hash", hash)
        .header("App-OS", APP_OS)
        .header("App-OS-Version", APP_OS_VERSION)
        .header("App-Version", APP_VERSION)
        .header("Accept-Language", "zh-CN")
}

fn apply_mirror(url: &str, mirror: Option<&str>) -> String {
    let Some(mirror) = mirror.map(str::trim).filter(|value| !value.is_empty()) else {
        return url.to_string();
    };

    for host in ["i.pximg.net", "i-f.pximg.net", "s.pximg.net"] {
        let marker = format!("://{host}");
        if let Some((_, rest)) = url.split_once(&marker) {
            let mirror = mirror.trim_end_matches('/');
            return if mirror.contains("://") {
                format!("{mirror}{rest}")
            } else {
                format!("https://{mirror}{rest}")
            };
        }
    }
    url.to_string()
}

/// UTC 时间戳，格式与 pixivpy 一致：`%Y-%m-%dT%H:%M:%S+00:00`
fn utc_now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let (year, month, day, hour, minute, second) = civil_from_unix(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

/// Unix 秒 → UTC 年月日时分秒（Howard Hinnant 的 civil_from_days 算法）。
fn civil_from_unix(secs: u64) -> (i64, u64, u64, u64, u64, u64) {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };

    (year, month, day, hour, minute, second)
}

fn build_http(mode: &str, proxy: Option<&str>) -> AppResult<reqwest::Client> {
    build_http_with_ua(mode, proxy, USER_AGENT, true)
}

/// 供更新检查等模块复用：代理规则一致，只换 User-Agent。
///
/// `follow_redirects` 为 false 时不自动跟随 3xx：更新检查要读 `Location`
/// 里的 Release tag，跟随之后就只剩页面 HTML 了。
pub(crate) fn build_http_with_ua(
    mode: &str,
    proxy: Option<&str>,
    user_agent: &str,
    follow_redirects: bool,
) -> AppResult<reqwest::Client> {
    let redirect = if follow_redirects {
        reqwest::redirect::Policy::default()
    } else {
        reqwest::redirect::Policy::none()
    };
    let mut builder = reqwest::Client::builder()
        .user_agent(user_agent)
        .timeout(REQUEST_TIMEOUT)
        .referer(true)
        .redirect(redirect);

    match mode {
        "proxy" => {
            let address = proxy.unwrap_or("").trim();
            if address.is_empty() {
                return Err(AppError::invalid("代理模式需要在设置里填写代理地址"));
            }
            let proxy = reqwest::Proxy::all(address)
                .map_err(|error| AppError::invalid(format!("代理地址无效：{error}")))?;
            builder = builder.proxy(proxy);
        }
        "system" => {
            // 环境变量优先，其次读 Windows「Internet 选项」里的系统代理
            if let Some(address) = system_proxy() {
                let proxy = reqwest::Proxy::all(&address)
                    .map_err(|error| AppError::invalid(format!("系统代理地址无效：{error}")))?;
                builder = builder.proxy(proxy);
            }
        }
        _ => {}
    }

    builder
        .build()
        .map_err(|error| AppError::internal(format!("初始化网络客户端失败：{error}")))
}

/// 系统代理：先看环境变量，再看 Windows 注册表里的「Internet 选项」。
fn system_proxy() -> Option<String> {
    env_proxy().or_else(registry_proxy)
}

fn env_proxy() -> Option<String> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim().to_string();
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

/// 启动子进程时隐藏控制台窗口。
///
/// GUI 程序（自身没有控制台）调用 console 程序（如 reg.exe）时，系统会新开一个黑框；
/// CREATE_NO_WINDOW 可以避免这个闪烁。
#[cfg(target_os = "windows")]
fn quiet_command(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = std::process::Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(target_os = "windows")]
fn registry_proxy() -> Option<String> {
    fn read(name: &str) -> Option<String> {
        let output = quiet_command("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
                "/v",
                name,
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text.lines().find(|line| line.contains(name))?;
        let value = line.trim_start().strip_prefix(name)?.trim_start();
        let (_, data) = value.split_once(char::is_whitespace)?;
        Some(data.trim().to_string())
    }

    let enabled = read("ProxyEnable")?;
    let enabled = enabled.trim();
    if enabled != "0x1" && enabled != "1" {
        return None;
    }

    proxy_for_https(&read("ProxyServer")?)
}

#[cfg(any(target_os = "windows", test))]
fn proxy_for_https(server: &str) -> Option<String> {
    let server = server.trim();
    let address = if server
        .split_once('=')
        .is_some_and(|(key, _)| !key.contains("://"))
    {
        server.split(';').find_map(|part| {
            let (scheme, value) = part.split_once('=')?;
            scheme
                .trim()
                .eq_ignore_ascii_case("https")
                .then(|| value.trim())
        })?
    } else {
        server
    };
    if address.is_empty() {
        return None;
    }
    if address.contains("://") {
        Some(address.to_owned())
    } else {
        Some(format!("http://{address}"))
    }
}

#[cfg(not(target_os = "windows"))]
fn registry_proxy() -> Option<String> {
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtworkType {
    Illust,
    Manga,
    Ugoira,
    Unknown,
}

fn artwork_type(value: &Value) -> ArtworkType {
    match value.get("type").and_then(Value::as_str) {
        Some("manga") => ArtworkType::Manga,
        Some("illust") => ArtworkType::Illust,
        Some("ugoira") => ArtworkType::Ugoira,
        _ => match value.get("illustType").or_else(|| value.get("illust_type"))
            .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        {
            Some(0) => ArtworkType::Illust,
            Some(1) => ArtworkType::Manga,
            Some(2) => ArtworkType::Ugoira,
            _ => ArtworkType::Unknown,
        },
    }
}

// 两组地址按原始页码对齐。空字符串是缺页占位，不能压缩后面的页码。
fn page_urls(illust: &Value) -> (Vec<String>, Vec<String>) {
    fn url<'a>(item: &'a Value, path: &str) -> Option<&'a str> {
        item.pointer(path)?.as_str().map(str::trim).filter(|s| !s.is_empty())
    }
    let pair = |item: &Value, single: bool| {
        let original = if single { url(item, "/meta_single_page/original_image_url") } else { None }
            .or_else(|| url(item, "/image_urls/original")).unwrap_or_default();
        let preview = url(item, "/image_urls/large").unwrap_or(original);
        (preview.to_owned(), original.to_owned())
    };
    match illust.get("meta_pages").and_then(Value::as_array) {
        Some(pages) if !pages.is_empty() => pages.iter().map(|page| pair(page, false)).unzip(),
        _ => {
            let (preview, original) = pair(illust, true);
            (vec![preview], vec![original])
        }
    }
}

// 悬停预览复用缩略图，优先保留整页比例；缺失时只回退到同页方图。
fn thumbnail_urls(illust: &Value) -> Vec<String> {
    let Some(pages) = illust.get("meta_pages").and_then(Value::as_array) else {
        return Vec::new();
    };
    pages.iter().map(|page| {
        ["medium", "square_medium"]
            .iter()
            .find_map(|key| page.get("image_urls")?.get(*key)?.as_str()
                .map(str::trim).filter(|url| !url.is_empty()))
            .unwrap_or_default()
            .to_owned()
    }).collect()
}

fn page_count(illust: &Value) -> i64 {
    let supplied = illust.get("meta_pages").and_then(Value::as_array).map_or(0, Vec::len);
    illust.get("page_count").and_then(Value::as_i64).unwrap_or(1).max(1).max(supplied as i64)
}

fn parse_illust(illust: &Value) -> IllustData {
    let tags = illust
        .get("tags")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.to_string();
                    let translated = item
                        .get("translated_name")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string);
                    Some(IllustTag {
                        name,
                        translated_name: translated,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let (_, image_urls) = page_urls(illust);

    IllustData {
        pixiv_id: illust.get("id").and_then(Value::as_i64).unwrap_or(0),
        title: illust
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        description: illust
            .get("caption")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        author_id: illust.pointer("/user/id").and_then(Value::as_i64).unwrap_or(0),
        author_name: illust
            .pointer("/user/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        author_avatar: illust
            .pointer("/user/profile_image_urls/medium")
            .and_then(Value::as_str)
            .map(str::to_string),
        create_date: illust
            .get("create_date")
            .and_then(Value::as_str)
            .map(str::to_string),
        page_count: page_count(illust),
        // 字段缺失时按可见处理，宁可多下也不误杀
        visible: illust
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        width: illust.get("width").and_then(Value::as_i64),
        height: illust.get("height").and_then(Value::as_i64),
        ai_type: illust.get("illust_ai_type").and_then(Value::as_i64).unwrap_or(1),
        tags,
        image_urls,
        is_ugoira: artwork_type(illust) == ArtworkType::Ugoira,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_preview_requires_matching_user_and_name() {
        let body = serde_json::json!({"user": {"id": 72, "name": " Alice "}});
        assert_eq!(matching_user_name(&body, 72).as_deref(), Some("Alice"));
        assert_eq!(matching_user_name(&body, 73), None);
        for user in [serde_json::json!({"name":"Alice"}), serde_json::json!({"id":72,"name":" "})] {
            assert_eq!(matching_user_name(&serde_json::json!({"user":user}), 72), None);
        }
    }

    #[test]
    #[ignore = "需要通过系统网络访问 Pixiv，不使用账号凭据"]
    fn oauth_endpoint_rejects_missing_client_id() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let http = build_http("system", None).unwrap();
                let response = send_oauth(&http, &[("grant_type", "authorization_code")], true)
                    .await
                    .unwrap();
                assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
                let body = response.json::<Value>().await.unwrap();
                assert_eq!(body["error"], "invalid_client");
            });
    }

    #[test]
    fn web_login_retries_failed_proxy_connections() {
        use tokio::net::TcpListener;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = format!("http://{}", proxy.local_addr().unwrap());
                let http = build_http("proxy", Some(&address)).unwrap();
                let server = tokio::spawn(async move {
                    let mut attempts = 0;
                    while let Ok((mut stream, _)) = proxy.accept().await {
                        attempts += 1;
                        let _ = stream
                            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                            .await;
                        if attempts == MAX_AUTH_ATTEMPTS {
                            break;
                        }
                    }
                    attempts
                });
                let error = send_oauth(&http, &[("code", "test-only")], true)
                    .await
                    .unwrap_err();
                assert!(error.message.contains("oauth.secure.pixiv.net"));
                assert!(!error.message.contains("test-only"));
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(1), server)
                        .await
                        .unwrap()
                        .unwrap(),
                    MAX_AUTH_ATTEMPTS
                );
            });
    }

    #[test]
    fn https_proxy_matches_windows_protocol_selection() {
        assert_eq!(
            proxy_for_https("127.0.0.1:7897").as_deref(),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            proxy_for_https("http=localhost:80; HTTPS=http://localhost:8080").as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(proxy_for_https("http=localhost:80"), None);
        assert_eq!(proxy_for_https(""), None);
    }

    #[test]
    fn streams_real_http_ranges_and_restarts_bad_responses() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("cover.png");
        let part = dest.with_extension("png.part");
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let bytes = png.into_inner();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = PixivClient::with_http(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            String::new(),
            None,
            1,
            Duration::ZERO,
            Duration::ZERO,
        );
        // 每组第一条响应对应带 Range 的请求。异常范围和 416 必须再发无 Range 请求。
        for scenario in [
            "resume",
            "wrong-start",
            "oversized",
            "ignored",
            "error-page",
            "junk",
        ] {
            let have = if scenario == "oversized" {
                bytes.len() + 4
            } else {
                12
            };
            let mut seed = bytes.clone();
            seed.resize(have, 1);
            std::fs::write(&part, seed).unwrap();
            std::fs::write(&dest, b"previous").unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/cover.png", listener.local_addr().unwrap());
            let body = bytes.clone();
            let server = std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                let len = body.len();
                let mut requests = Vec::new();
                loop {
                    let Ok((mut stream, _)) = listener.accept() else {
                        assert!(Instant::now() < deadline, "{scenario}: missing request");
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let range = BufReader::new(&stream)
                        .lines()
                        .map(Result::unwrap)
                        .take_while(|line| !line.is_empty())
                        .filter(|line| line.to_ascii_lowercase().starts_with("range:"))
                        .last();
                    requests.push(range.map(|v| v.split_once(':').unwrap().1.trim().to_owned()));
                    let (status, payload): (String, &[u8]) = match (scenario, requests.len()) {
                        ("resume", 1) | ("wrong-start", 1) => {
                            let start = if scenario == "resume" { have } else { have + 1 };
                            (
                                format!(
                                    "206 Partial Content\r\nContent-Range: bytes {start}-{}/{len}",
                                    len - 1
                                ),
                                &body[start..],
                            )
                        }
                        ("oversized", 1) => (
                            format!("416 Range Not Satisfiable\r\nContent-Range: bytes */{len}"),
                            b"",
                        ),
                        ("error-page", _) => ("200 OK".into(), b"<html>proxy error</html>"),
                        ("junk", _) => ("200 OK".into(), b"invalid binary reply"),
                        _ => ("200 OK".into(), &body),
                    };
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    )
                    .unwrap();
                    stream.write_all(payload).unwrap();
                    if requests.len() == 2 || !matches!(scenario, "wrong-start" | "oversized") {
                        return requests;
                    }
                }
            });
            let result = runtime.block_on(client.fetch_image_to(&url, &dest, None));
            let requests = server.join().unwrap();
            assert_eq!(requests[0], Some(format!("bytes={have}-")));
            if requests.len() == 2 {
                assert_eq!(requests[1], None);
            }
            if matches!(scenario, "error-page" | "junk") {
                assert!(result.is_err());
                assert_eq!(std::fs::read(&dest).unwrap(), b"previous");
            } else {
                assert_eq!(result.unwrap(), format!("{:x}", Sha256::digest(&bytes)));
                assert_eq!(std::fs::read(&dest).unwrap(), bytes);
                assert!(!part.exists());
            }
        }
    }

    #[test]
    fn resume_requires_one_matching_range_through_eof() {
        use reqwest::header::{CONTENT_RANGE, HeaderMap};
        const PARTIAL_CONTENT: reqwest::StatusCode = reqwest::StatusCode::PARTIAL_CONTENT;

        let mut headers = HeaderMap::new();
        assert!(download_plan(PARTIAL_CONTENT, &headers, Some(6), 4).is_err());
        for range in [
            "bytes 3-9/10",
            "bytes 5-9/10",
            "bytes 4-8/10",
            "bytes 4-10/10",
            "bytes 4-3/4",
            "bytes 4-9/*",
            "bytes 4-9/0",
            "bytes +4-9/10",
            "bytes 4-9/18446744073709551616",
            "bytes 4-9/10, 4-9/10",
            "items 4-9/10",
        ] {
            headers.insert(CONTENT_RANGE, range.parse().unwrap());
            assert!(
                download_plan(PARTIAL_CONTENT, &headers, None, 4).is_err(),
                "{range}"
            );
        }
        headers.insert(CONTENT_RANGE, "bytes 4-9/10".parse().unwrap());
        for len in [Some(6), None] {
            let plan = download_plan(PARTIAL_CONTENT, &headers, len, 4).unwrap();
            assert_eq!((plan.offset, plan.total), (4, Some(10)));
            assert!(download_complete(plan.total, 10, 10));
            assert!(!download_complete(plan.total, 9, 9));
            assert!(!download_complete(plan.total, 11, 11));
            assert!(!download_complete(plan.total, 10, 9));
        }
        assert!(download_plan(PARTIAL_CONTENT, &headers, Some(10), 4).is_err());
        headers.append(CONTENT_RANGE, "bytes 4-9/10".parse().unwrap());
        assert!(download_plan(PARTIAL_CONTENT, &headers, Some(6), 4).is_err());
    }

    #[test]
    fn unsatisfied_range_never_finalizes_a_part_even_at_equal_length() {
        use reqwest::header::{CONTENT_RANGE, HeaderMap};
        let status = reqwest::StatusCode::RANGE_NOT_SATISFIABLE;

        let mut headers = HeaderMap::new();
        assert!(download_plan(status, &headers, None, 4).is_err());
        for range in ["bytes */4", "bytes */3", "bytes */5", "invalid"] {
            headers.insert(CONTENT_RANGE, range.parse().unwrap());
            assert!(download_plan(status, &headers, Some(1), 4).is_err());
        }
    }

    #[test]
    fn full_download_restarts_images_and_archives_but_rejects_error_bodies() {
        use reqwest::StatusCode;
        use reqwest::header::{CONTENT_TYPE, HeaderMap};

        let mut headers = HeaderMap::new();
        for mime in ["image/jpeg", "application/zip", "application/octet-stream"] {
            headers.insert(CONTENT_TYPE, mime.parse().unwrap());
            let plan = download_plan(StatusCode::OK, &headers, Some(10), 4).unwrap();
            assert_eq!((plan.offset, plan.total), (0, Some(10)));
            assert!(download_plan(StatusCode::OK, &headers, None, 0).is_ok());
        }
        assert!(download_complete(None, 7, 7));
        assert!(!download_complete(None, 0, 0));
        assert!(download_plan(StatusCode::OK, &headers, Some(0), 4).is_err());
        assert!(download_plan(StatusCode::NO_CONTENT, &headers, None, 4).is_err());
        assert!(download_plan(StatusCode::BAD_GATEWAY, &headers, Some(5), 4).is_err());
        for mime in [
            "Text/HTML; charset=utf-8",
            "application/problem+json",
            "application/xml",
        ] {
            headers.insert(CONTENT_TYPE, mime.parse().unwrap());
            assert!(download_plan(StatusCode::OK, &headers, Some(10), 4).is_err());
        }
        assert!(check_download_prefix(b"PK\x03\x04").unwrap());
        assert!(check_download_prefix(b"\xff\xd8\xff").unwrap());
        assert!(!check_download_prefix(b" \n").unwrap());
        assert!(check_download_prefix(b"  <html>").is_err());
        assert!(check_download_prefix(b"{\"error\":true}").is_err());
    }

    #[test]
    fn formats_utc_timestamp_like_pixivpy() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_unix(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }

    #[test]
    fn manga_is_not_inferred_from_page_count() {
        let page = parse_online_page(&serde_json::json!({"illusts":[
            {"id":1,"type":"manga","page_count":1},
            {"id":2,"type":"illust","page_count":8},
            {"id":3,"type":"ugoira"}, {"id":4,"page_count":20}
        ]}));
        let kinds: Vec<_> = page.items.iter().map(|item| item.artwork_type).collect();
        assert_eq!(kinds, [ArtworkType::Manga, ArtworkType::Illust, ArtworkType::Ugoira, ArtworkType::Unknown]);
        assert!(page.items[2].is_ugoira);
        let web = parse_web_illust(&serde_json::json!({"id":"5","illustType":1})).unwrap();
        assert_eq!(web.artwork_type, ArtworkType::Manga);
    }

    #[test]
    fn manga_preserves_missing_page_indices() {
        let item = serde_json::json!({"id":7,"type":"manga","meta_pages":[
            {"image_urls":{"large":"a","original":"A","square_medium":"s"}}, {},
            {"image_urls":{"large":"c","medium":"m","square_medium":"square"}}, {"image_urls":{"original":"D"}}
        ]});
        let (preview, original) = page_urls(&item);
        assert_eq!(thumbnail_urls(&item), ["s", "", "m", ""]);
        assert_eq!(preview, ["a", "", "c", "D"]);
        assert_eq!(original, ["A", "", "", "D"]);
        let data = parse_illust(&item);
        assert_eq!(data.page_count, 4);
        assert_eq!(data.image_urls, original);
    }

    #[test]
    fn parses_multi_page_illust() {
        let value: Value = serde_json::from_str(
            r#"{
                "id": 112290978,
                "title": "测试作品",
                "caption": "<p>描述</p>",
                "create_date": "2024-01-02T03:04:05+09:00",
                "page_count": 2,
                "width": 1200,
                "height": 800,
                "illust_ai_type": 2,
                "user": {
                    "id": 12345,
                    "name": "老鼠公爵",
                    "profile_image_urls": { "medium": "https://i.pximg.net/avatar.jpg" }
                },
                "tags": [
                    { "name": "R-18", "translated_name": "" },
                    { "name": "オリジナル", "translated_name": "原创" }
                ],
                "meta_pages": [
                    { "image_urls": { "original": "https://i.pximg.net/a_p0.jpg" } },
                    { "image_urls": { "original": "https://i.pximg.net/a_p1.jpg" } }
                ]
            }"#,
        )
        .unwrap();

        let data = parse_illust(&value);
        assert_eq!(data.pixiv_id, 112290978);
        assert_eq!(data.author_id, 12345);
        assert_eq!(data.author_name, "老鼠公爵");
        assert_eq!(data.ai_type, 2);
        assert_eq!(data.page_count, 2);
        assert_eq!(data.image_urls.len(), 2);
        assert_eq!(data.tags.len(), 2);
        // 空 translated_name 会被丢掉，避免把空串写进库
        assert_eq!(data.tags[0].name, "R-18");
        assert!(data.tags[0].translated_name.is_none());
        assert_eq!(data.tags[1].translated_name.as_deref(), Some("原创"));
    }

    #[test]
    fn parses_single_page_illust_without_optional_fields() {
        let value: Value = serde_json::from_str(
            r#"{
                "id": 500,
                "title": "单页",
                "meta_single_page": { "original_image_url": "https://i.pximg.net/b.jpg" }
            }"#,
        )
        .unwrap();

        let data = parse_illust(&value);
        assert_eq!(data.image_urls, vec!["https://i.pximg.net/b.jpg"]);
        assert_eq!(data.page_count, 1);
        assert_eq!(data.ai_type, 1, "缺失 ai_type 按非 AI 处理");
        assert!(data.tags.is_empty());
        assert!(data.width.is_none());
    }

    #[test]
    fn invisible_illust_is_hidden() {
        // visible=false：已删除或作者设为非公开，图片是 limit_unknown 占位图
        let value: Value =
            serde_json::from_str(r#"{"id": 7, "title": "隐藏", "visible": false}"#).unwrap();
        assert!(!parse_illust(&value).visible);

        // 字段缺失时按可见处理，宁可多下也不误杀
        let value: Value = serde_json::from_str(r#"{"id": 8, "title": "正常"}"#).unwrap();
        assert!(parse_illust(&value).visible);
    }

    #[test]
    fn parses_tag_suggestions() {
        let data = serde_json::json!({"tags": [
            {"name": "初音ミク", "translated_name": "初音未来"},
            {"name": "Pix OwO", "translated_name": null},
            {"name": " "}, {}
        ]});
        let tags = parse_tag_suggestions(&data).unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].1.as_deref(), Some("初音未来"));
        assert_eq!(tags[1], ("Pix OwO".to_owned(), None));
        assert!(parse_tag_suggestions(&Value::Null).is_err());
    }

    #[test]
    fn parses_following_user_previews() {
        // `/v1/user/following` 的真实字段是 user_previews，不是 users
        let value: Value = serde_json::from_str(
            r#"{
                "user_previews": [{
                    "user": {
                        "id": 123,
                        "name": "作者",
                        "comment": "hi",
                        "is_followed": true,
                        "profile_image_urls": { "medium": "https://i.pximg.net/a.png" }
                    },
                    "illusts": [],
                    "novels": []
                }],
                "next_url": "https://app-api.pixiv.net/v1/user/following?user_id=1&restrict=public&offset=30"
            }"#,
        )
        .unwrap();
        let users = value
            .get("user_previews")
            .and_then(Value::as_array)
            .unwrap();
        let parsed: Vec<_> = users.iter().filter_map(parse_following_user).collect();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].user_id, 123);
        assert_eq!(parsed[0].name, "作者");
        assert!(parsed[0].is_followed);
    }

    #[test]
    fn parses_comment_avatar_across_v3_and_v1() {
        // v3：头像在 profile_image_urls.medium
        let v3: Value = serde_json::from_str(
            r#"{
                "id": 1,
                "comment": "hi",
                "user": {
                    "id": 2,
                    "name": "u",
                    "profile_image_urls": { "medium": "https://i.pximg.net/v3.jpg" }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            parse_comment(&v3).and_then(|c| c.user_avatar).as_deref(),
            Some("https://i.pximg.net/v3.jpg")
        );

        // v1：头像在 px_50x50
        let v1: Value = serde_json::from_str(
            r#"{
                "id": 2,
                "comment": "hi",
                "user": {
                    "id": 2,
                    "name": "u",
                    "profile_image_urls": { "px_50x50": "https://i.pximg.net/v1.jpg" }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            parse_comment(&v1).and_then(|c| c.user_avatar).as_deref(),
            Some("https://i.pximg.net/v1.jpg")
        );
    }

    #[test]
    fn discovery_distinguishes_empty_results_from_missing_lists() {
        let url = discovery_request_url("r18", None).unwrap();
        let parse = |body: serde_json::Value| parse_discovery(&body, &url, "r18", None);
        assert!(parse(serde_json::json!({"thumbnails":{"illust":[]}})).unwrap().items.is_empty());
        assert!(parse(serde_json::json!({"unexpected":true})).is_err());
        assert!(parse(serde_json::json!({"items":[{"unexpected":true}]})).is_err());
    }

    #[test]
    fn discovery_can_continue_when_pixiv_returns_items_without_a_cursor() {
        let url = discovery_request_url("r18", None).unwrap();
        let first = serde_json::json!({"thumbnails": {"illust": [{"id": "41"}]}});
        let first_page = parse_discovery(&first, &url, "r18", None).unwrap();
        assert_eq!(first_page.items[0].illust_id, 41);
        assert_eq!(first_page.next.as_deref(), Some("discovery-batch:1"));
        let next_url = discovery_request_url("r18", first_page.next.as_deref()).unwrap();
        assert_eq!(next_url, url);
        let second = serde_json::json!({"thumbnails": {"illust": [{"id": "42"}]}});
        let second_page = parse_discovery(&second, &next_url, "r18", first_page.next.as_deref()).unwrap();
        assert_eq!(second_page.items[0].illust_id, 42);
        assert_eq!(second_page.next.as_deref(), Some("discovery-batch:2"));
        let empty = serde_json::json!({"thumbnails": {"illust": []}});
        assert!(parse_discovery(&empty, &next_url, "r18", second_page.next.as_deref()).unwrap().next.is_none());
    }

    #[test]
    fn discovery_uses_relative_page_links_on_the_same_endpoint_and_mode() {
        let url = discovery_request_url("r18", None).unwrap();
        let body = serde_json::json!({
            "thumbnails": {"illust": [{"id": "41"}]},
            "next": "/ajax/discovery/artworks?offset=60"
        });
        let page = parse_discovery(&body, &url, "r18", None).unwrap();
        let next = discovery_request_url("r18", page.next.as_deref()).unwrap();
        assert_eq!(next.path(), url.path());
        assert_eq!(next.query(), Some("offset=60&mode=r18"));
        for invalid in [
            "https://elsewhere.invalid/ajax/discovery/artworks?mode=r18",
            "/ajax/other?offset=60",
            "?mode=safe&offset=60",
        ] {
            assert!(discovery_request_url("r18", Some(invalid)).is_err());
        }
    }

    #[test]
    fn app_list_prefers_the_single_or_first_page_original() {
        let page = parse_online_page(&serde_json::json!({"illusts": [
            {
                "id": 1,
                "meta_single_page": {"original_image_url": "single.png"},
                "image_urls": {"original": "legacy.jpg", "large": "large.jpg"}
            },
            {
                "id": 2,
                "meta_single_page": {"original_image_url": " "},
                "meta_pages": [
                    {"image_urls": {"original": "p0.png"}},
                    {"image_urls": {"original": "p1.png"}}
                ],
                "image_urls": {"original": "legacy.jpg"}
            },
            {
                "id": 3,
                "meta_pages": [{"image_urls": {"original": ""}}],
                "image_urls": {"original": "legacy.jpg"}
            },
            {
                "id": 4,
                "meta_pages": [{}, {"image_urls": {"original": "p1.png"}}],
                "image_urls": {"large": "large.jpg"}
            }
        ]}));
        assert_eq!(page.items[0].url_original, "single.png");
        assert_eq!(page.items[0].url_large, "large.jpg");
        assert_eq!(page.items[1].url_original, "p0.png");
        assert_eq!(page.items[2].url_original, "legacy.jpg");
        assert!(page.items[3].url_original.is_empty());
    }

    #[test]
    fn discovery_thumbnail_populates_distinct_medium_and_large_images() {
        let thumbnail = "https://i.pximg.net/c/250x250_80_a2/custom-thumb/img/2025/01/02/03/04/05/42_p0_custom1200.jpg";
        let body = serde_json::json!({"id": "42", "url": thumbnail});
        let illust = parse_web_illust(&body).unwrap();
        assert_eq!(illust.url_square, thumbnail);
        assert_eq!(illust.url_medium, "https://i.pximg.net/c/540x540_70/img-master/img/2025/01/02/03/04/05/42_p0_master1200.jpg");
        assert_eq!(illust.url_large, "https://i.pximg.net/img-master/img/2025/01/02/03/04/05/42_p0_master1200.jpg");
        assert!(illust.url_original.is_empty());
        assert!(web_illust_master_path(thumbnail, 43).is_none());
    }

    #[test]
    fn discovery_keeps_the_provided_image_sizes_and_original() {
        let body = serde_json::json!({
            "id": "42",
            "url": "https://i.pximg.net/square.jpg",
            "urls": {
                "medium": "https://i.pximg.net/medium.jpg",
                "regular": "https://i.pximg.net/large.jpg",
                "original": "https://i.pximg.net/original.png"
            }
        });
        let illust = parse_web_illust(&body).unwrap();
        assert_eq!(illust.url_square, "https://i.pximg.net/square.jpg");
        assert_eq!(illust.url_medium, "https://i.pximg.net/medium.jpg");
        assert_eq!(illust.url_large, "https://i.pximg.net/large.jpg");
        assert_eq!(illust.url_original, "https://i.pximg.net/original.png");
    }

    #[test]
    fn parses_comment_stamp() {
        // 带表情的评论：stamp_url 解析出来，没有文字也不塞占位
        let value: Value = serde_json::from_str(
            r#"{
                "id": 3,
                "comment": "",
                "user": { "id": 2, "name": "u" },
                "stamp": {
                    "stamp_id": 304,
                    "stamp_url": "https://s.pximg.net/common/images/stamp/generated-stamps/304_s.jpg?20180605"
                }
            }"#,
        )
        .unwrap();
        let comment = parse_comment(&value).unwrap();
        assert_eq!(
            comment.stamp_url.as_deref(),
            Some("https://s.pximg.net/common/images/stamp/generated-stamps/304_s.jpg?20180605")
        );
        assert_eq!(comment.comment, "", "有表情时正文保持原样");
    }

    #[test]
    fn parses_plain_text_comment_without_stamp() {
        // 纯文字评论：没有 stamp，正文原样保留
        let value: Value = serde_json::from_str(
            r#"{
                "id": 4,
                "comment": "好看！",
                "user": { "id": 2, "name": "u" },
                "stamp": null
            }"#,
        )
        .unwrap();
        let comment = parse_comment(&value).unwrap();
        assert!(comment.stamp_url.is_none());
        assert_eq!(comment.comment, "好看！");

        // 既无文字也无表情：仍然用占位，避免空白行
        let empty: Value =
            serde_json::from_str(r#"{"id": 5, "comment": "  ", "stamp": null}"#).unwrap();
        let comment = parse_comment(&empty).unwrap();
        assert!(comment.stamp_url.is_none());
        assert_eq!(comment.comment, "[无可读内容]");
    }
}

// ── 在线浏览 ──────────────────────────────────────────────────
//
// 本地模式之外的第二套界面用这套结构：只保留卡片与详情要显示的字段，
// 图片地址按 Pixiv 给的三档尺寸分开存，前端按场景挑一档，不用自己拼 URL。

/// 在线作品卡片
#[derive(Debug, Clone, Serialize)]
pub struct OnlineIllust {
    pub artwork_type: ArtworkType,
    pub illust_id: i64,
    pub title: String,
    /// 方形小图
    pub url_square: String,
    /// 540px 宽，卡片主图
    pub url_medium: String,
    /// 1200px 宽，详情大图
    pub url_large: String,
    /// 原图。只有把列表画质设为 original 时才用，剩下的场景都太费流量
    pub url_original: String,
    pub width: i64,
    pub height: i64,
    pub page_count: i64,
    pub user_id: i64,
    pub user_name: String,
    pub user_avatar: Option<String>,
    pub create_date: Option<String>,
    pub ai_type: i64,
    pub is_ugoira: bool,
    pub is_r18: bool,
    pub tags: Vec<String>,
    pub total_view: i64,
    pub total_bookmarks: i64,
    pub is_bookmarked: bool,
}

/// 一页在线结果：`next` 是 Pixiv 的 `next_url`，为空表示已经到底。
#[derive(Debug, Clone, Serialize)]
pub struct OnlinePage {
    pub items: Vec<OnlineIllust>,
    pub next: Option<String>,
}

/// 一条作品评论
#[derive(Debug, Clone, Serialize)]
pub struct OnlineComment {
    pub id: i64,
    pub user_id: i64,
    pub user_name: String,
    pub user_avatar: Option<String>,
    pub comment: String,
    pub date: Option<String>,
    pub is_liked: bool,
    pub like_count: Option<i64>,
    /// 表情/贴图地址；纯文字评论为 None
    pub stamp_url: Option<String>,
    /// 是否还有回复（v3 评论对象字段）
    pub has_replies: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnlineCommentPage {
    pub items: Vec<OnlineComment>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnlineUserCover {
    pub url: String,
    pub is_r18: bool,
    pub ai_type: i64,
}

/// 关注列表里的一行（`/v1/user/following`）
#[derive(Debug, Clone, Serialize)]
pub struct OnlineUserBrief {
    pub user_id: i64,
    pub name: String,
    pub avatar: Option<String>,
    pub comment: Option<String>,
    pub is_followed: bool,
    pub covers: Vec<OnlineUserCover>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnlineUserPage {
    pub items: Vec<OnlineUserBrief>,
    pub next: Option<String>,
}

/// 在线作者（用户详情）
#[derive(Debug, Clone, Serialize)]
pub struct OnlineUser {
    pub user_id: i64,
    pub name: String,
    pub avatar: Option<String>,
    pub comment: Option<String>,
    pub total_illusts: i64,
    pub total_manga: Option<i64>,
    pub total_follows: i64,
    pub is_followed: bool,
}

/// 在线查看器用的详情。
///
/// 图片刻意取 1200px 大图（`image_urls.large`），不走下载用的原图：
/// 原图动辄十几 MB，翻页和图片缓存都扛不住，而查看器不需要那点像素。
#[derive(Debug, Clone, Serialize)]
pub struct OnlineDetail {
    pub artwork_type: ArtworkType,
    pub illust_id: i64,
    pub title: String,
    pub description: String,
    pub author_id: i64,
    pub author_name: String,
    pub author_avatar: Option<String>,
    pub create_date: Option<String>,
    pub page_count: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub ai_type: i64,
    pub is_ugoira: bool,
    pub is_r18: bool,
    pub tags: Vec<IllustTag>,
    pub thumbnail_urls: Vec<String>,
    /// 每页 1200px 图；缺 large 时退回原图
    pub image_urls: Vec<String>,
    /// 每页原图。详情画质设为 original 时才用
    pub original_urls: Vec<String>,
    pub total_view: i64,
    pub total_bookmarks: i64,
}

impl PixivClient {
    /// 带 token 的 GET：节流、鉴权、重试、错误码归一都在这里。
    ///
    /// 重试分三类：
    /// - 连接/超时（偶发断流）：退避后重试；
    /// - 5xx：服务端瞬时故障，退避后重试；
    /// - 401：票失效，换票后重试一次（不占网络重试次数）；
    /// 429 的等待时间以服务端 `Retry-After` 为准，最多压到 20 秒，
    /// 免得一条限流响应把整个在线界面卡死。
    /// 在线浏览用的 GET：间隔更长，命中风控冷却时直接失败；带短期缓存。
    async fn api_get_online(&self, url: &str) -> AppResult<Value> {
        let epoch = self.cache_epoch.load(Ordering::SeqCst);
        if let Some(hit) = self.cache_get(url) {
            return Ok(hit);
        }
        let value = self.api_get_with(url, self.online_interval).await?;
        self.cache_put(url, &value, epoch);
        Ok(value)
    }

    fn cache_get(&self, url: &str) -> Option<Value> {
        let now = Instant::now();
        let mut guard = self.api_cache.lock().ok()?;
        if let Some(entry) = guard.get(url) {
            if entry.until > now {
                return Some(entry.body.clone());
            }
        }
        guard.remove(url);
        None
    }

    fn cache_put(&self, url: &str, body: &Value, epoch: u64) {
        let Ok(mut guard) = self.api_cache.lock() else {
            return;
        };
        if self.cache_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        let now = Instant::now();
        guard.retain(|_, entry| entry.until > now);
        if guard.len() >= API_CACHE_LIMIT {
            guard.clear();
        }
        guard.insert(
            url.to_string(),
            CachedBody {
                body: body.clone(),
                until: now + cache_ttl(url),
            },
        );
    }

    /// 清空在线接口的短期缓存。
    ///
    /// 用户手动刷新时调用：`cache_ttl` 内（列表 2–5 分钟）的旧响应不能
    /// 顶替主动刷新，否则界面上看不出任何变化。只清缓存，不影响 token。
    /// 清表和拒绝旧响应回填使用同一把锁。
    pub fn clear_api_cache(&self) {
        if let Ok(mut guard) = self.api_cache.lock() {
            self.cache_epoch.fetch_add(1, Ordering::SeqCst);
            guard.clear();
        }
    }

    async fn api_get_with(&self, url: &str, interval: Duration) -> AppResult<Value> {
        // 冷却期内不发请求：429 之后继续硬试只会把风控拖得更久
        if let Some(left) = self.cooldown_left() {
            return Err(AppError::internal(format!(
                "Pixiv 风控冷却中，请 {} 秒后再试",
                left.as_secs().max(1)
            )));
        }

        let mut attempt = 0usize;
        let mut auth_retried = false;
        loop {
            self.throttle_for(interval).await;
            let token = self.access_token().await?;
            let response = match stamp(self.http.get(url))
                .bearer_auth(token)
                .header("Referer", "https://app-api.pixiv.net/")
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    if attempt + 1 < MAX_API_ATTEMPTS && is_transient(&error) {
                        sleep_backoff(attempt).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(AppError::internal(format!("请求 Pixiv 失败：{error}")));
                }
            };

            let status = response.status();
            if status == reqwest::StatusCode::UNAUTHORIZED && !auth_retried {
                auth_retried = true;
                self.invalidate_token();
                continue;
            }
            // 429 不重试，直接进全局冷却：用户看到一条明确的提示，
            // 比在后台把重试次数打满、让风控持续累积要好。
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.note_rate_limited();
                self.note_blocked(60);
                return Err(AppError::internal(
                    "Pixiv 接口限流（HTTP 429），已暂停在线请求 60 秒",
                ));
            }
            if status.is_server_error() && attempt + 1 < MAX_API_ATTEMPTS {
                sleep_backoff(attempt).await;
                attempt += 1;
                continue;
            }
            return self.read_api_json(response).await;
        }
    }

    /// 把响应统一翻译成 JSON 或带 code 的错误。
    async fn read_api_json(&self, response: reqwest::Response) -> AppResult<Value> {
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(AppError::new(
                "AUTH",
                "Pixiv 登录已失效，请在设置里更新 Refresh Token",
            ));
        }
        // 403 不等于 token 失效：Pixiv 也会用它拦风控、地区限制和异常出口 IP，
        // 混成「请更新 token」只会让人白折腾一轮。
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(AppError::internal(
                "Pixiv 拒绝访问（HTTP 403）：可能被风控或出口被拦，换条线路再试",
            ));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            crate::logging::write("WARN", "online", &format!("HTTP 404: {}", response.url()));
            return Err(AppError::not_found("Pixiv 上没有找到这个资源"));
        }
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            self.note_rate_limited();
            return Err(AppError::internal("Pixiv 接口限流（HTTP 429），稍后再试"));
        }
        if !status.is_success() {
            return Err(AppError::internal(format!(
                "Pixiv 返回 HTTP {}",
                status.as_u16()
            )));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|error| AppError::internal(format!("Pixiv 响应无法解析：{error}")))?;
        if let Some(message) = body.pointer("/error/message").and_then(Value::as_str) {
            return Err(AppError::internal(format!("Pixiv 返回错误：{message}")));
        }
        self.note_success();
        Ok(body)
    }

    /// 拉一页在线列表。`url` 由调用方拼好（含 `filter=for_android`），
    /// 翻页时直接传上一页的 `next_url`。
    pub async fn online_feed(&self, url: &str) -> AppResult<OnlinePage> {
        let value = self.api_get_online(url).await?;
        Ok(parse_online_page(&value))
    }

    /// 网页版 discovery（`/ajax/discovery/artworks`）。
    ///
    /// 网页 ajax 只认 PHPSESSID，不认 App OAuth token；没配置会话时
    /// 明确报错，而不是返回空列表让人以为「没有内容」。
    pub async fn discovery(&self, mode: &str, next: Option<&str>) -> AppResult<OnlinePage> {
        let session = settings::web_session()?.ok_or_else(|| {
            AppError::new("WEB_SESSION_MISSING", "R18 发现需要网页会话，请登录当前 Pixiv 账号。")
        })?;
        let url = discovery_request_url(mode, next)?;
        self.throttle_online().await;

        let response = self
            .http
            .get(url.clone())
            .header("User-Agent", WEB_USER_AGENT)
            .header("Referer", "https://www.pixiv.net/")
            .header("Cache-Control", "no-cache")
            .header("Accept", "application/json")
            .header("Cookie", format!("PHPSESSID={}", session.trim()))
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|error| AppError::internal(format!("请求 Pixiv 发现失败：{error}")))?;

        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(AppError::new(
                "WEB_SESSION_REJECTED",
                "Pixiv 拒绝了发现请求，网页会话可能已失效。请更新网页会话后重试。",
            ));
        }
        if !status.is_success() {
            return Err(AppError::internal(format!(
                "Pixiv 发现接口返回 HTTP {}",
                status.as_u16()
            )));
        }
        let body: Value = response
            .json()
            .await
            .map_err(|error| AppError::internal(format!("Pixiv 发现响应无法解析：{error}")))?;
        if body.get("error").and_then(Value::as_bool).unwrap_or(false) {
            let message = body
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            return Err(AppError::internal(format!("Pixiv 发现返回错误：{message}")));
        }
        parse_discovery(body.get("body").unwrap_or(&Value::Null), &url, mode, next)
    }

    /// 收藏 / 取消收藏（公开收藏）。
    pub async fn set_bookmark(&self, illust_id: i64, bookmarked: bool) -> AppResult<()> {
        // Pixiv 的收藏接口不是同一版本：新增走 v2，删除只有 v1。
        // 之前统一拼成 `/v2/illust/bookmark/delete`，取消收藏必然 404。
        let url = if bookmarked {
            format!("{API_BASE}/v2/illust/bookmark/add")
        } else {
            format!("{API_BASE}/v1/illust/bookmark/delete")
        };
        let mut form = vec![("illust_id", illust_id.to_string())];
        if bookmarked {
            form.push(("restrict", "public".to_string()));
        }
        let mut auth_retried = false;
        loop {
            self.ensure_online_ready()?;
            self.throttle_online().await;
            let token = self.access_token().await?;
            let response = stamp(self.http.post(&url))
                .bearer_auth(token)
                .form(&form)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|error| AppError::internal(format!("收藏请求失败：{error}")))?;

            let status = response.status();
            if status == reqwest::StatusCode::UNAUTHORIZED && !auth_retried {
                auth_retried = true;
                self.invalidate_token();
                continue;
            }
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(AppError::new(
                    "AUTH",
                    "Pixiv 登录已失效，请在设置里更新 Refresh Token",
                ));
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(AppError::internal(
                    "Pixiv 拒绝收藏操作（HTTP 403）：可能被风控，稍后再试",
                ));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.note_rate_limited();
                self.note_blocked(60);
                return Err(AppError::internal(
                    "Pixiv 接口限流（HTTP 429），已暂停在线请求 60 秒",
                ));
            }
            if !status.is_success() {
                let body: Value = response.json().await.unwrap_or(Value::Null);
                let message = body
                    .pointer("/error/message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty());
                let detail = message
                    .map(|message| format!("：{message}"))
                    .unwrap_or_default();
                return Err(AppError::internal(format!(
                    "收藏失败（HTTP {}）{detail}",
                    status.as_u16()
                )));
            }
            self.note_success();
            self.invalidate_bookmark_cache(illust_id);
            return Ok(());
        }
    }

    /// 清掉某个作者的详情与关注状态缓存：关注 / 取关之后必须让下一次进作者页拿到新状态。
    ///
    /// 同时清掉关注列表和动态流：刚关注的人要立刻出现在「关注」页，
    /// 他的新作也该出现在「动态」里。
    fn invalidate_user_detail(&self, user_id: i64) {
        let detail = format!("{API_BASE}/v1/user/detail?user_id={user_id}&filter=for_android");
        let follow = format!("{API_BASE}/v1/user/follow/detail?user_id={user_id}");
        if let Ok(mut guard) = self.api_cache.lock() {
            guard.remove(&detail);
            guard.remove(&follow);
            guard.retain(|key, _| {
                !key.contains("/v1/user/following") && !key.contains("/v2/illust/follow")
            });
        }
    }

    /// 清掉某个作品的评论缓存：发完评论必须让下一次拉取拿到新内容。
    fn invalidate_comment_cache(&self, illust_id: i64) {
        if let Ok(mut guard) = self.api_cache.lock() {
            guard.retain(|key, _| {
                // v3 与 v1 的评论列表都要清：免得发完评论还看到旧列表
                !key.contains(&format!("/illust/comments?illust_id={illust_id}"))
            });
        }
    }

    /// 删除评论时只有 comment_id、拿不到作品 ID：直接清掉所有评论列表/回复缓存。
    fn invalidate_all_comment_caches(&self) {
        if let Ok(mut guard) = self.api_cache.lock() {
            guard.retain(|key, _| {
                !key.contains("/illust/comments") && !key.contains("/illust/comment/replies")
            });
        }
    }

    /// 评论写操作要求 `X-User-Id`（当前登录用户 ID）；缺失时 Pixiv 返回 404。
    async fn comment_user_id(&self) -> AppResult<String> {
        let (user_id, _) = self.self_user().await?;
        Ok(user_id.to_string())
    }

    /// 发布评论。成功后清评论缓存，列表下次拉取能看到新评论。
    ///
    /// 评论写接口固定在 v1；请求必须带 `X-User-Id`，否则 Pixiv 返回 404。
    pub async fn add_comment(
        &self,
        illust_id: i64,
        comment: &str,
        parent_comment_id: Option<i64>,
    ) -> AppResult<()> {
        let endpoint = format!("{API_BASE}/v1/illust/comment/add");
        let mut form = vec![
            ("illust_id", illust_id.to_string()),
            ("comment", comment.to_string()),
        ];
        if let Some(parent) = parent_comment_id {
            form.push(("parent_comment_id", parent.to_string()));
        }
        let user_id = self.comment_user_id().await?;
        let mut auth_retried = false;
        loop {
            self.ensure_online_ready()?;
            self.throttle_online().await;
            let token = self.access_token().await?;
            let response = stamp(self.http.post(&endpoint))
                .bearer_auth(token)
                .header("X-User-Id", user_id.as_str())
                .form(&form)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|error| AppError::internal(format!("评论发布请求失败：{error}")))?;

            let status = response.status();
            if status == reqwest::StatusCode::UNAUTHORIZED && !auth_retried {
                auth_retried = true;
                self.invalidate_token();
                continue;
            }
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(AppError::new(
                    "AUTH",
                    "Pixiv 登录已失效，请在设置里更新 Refresh Token",
                ));
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(AppError::internal(
                    "Pixiv 拒绝评论发布（HTTP 403）：可能被风控，稍后再试",
                ));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.note_rate_limited();
                self.note_blocked(60);
                return Err(AppError::internal(
                    "Pixiv 接口限流（HTTP 429），已暂停在线请求 60 秒",
                ));
            }
            if !status.is_success() {
                let body: Value = response.json().await.unwrap_or(Value::Null);
                let message = body
                    .pointer("/error/message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty());
                let detail = message
                    .map(|message| format!("：{message}"))
                    .unwrap_or_default();
                return Err(AppError::internal(format!(
                    "评论发布失败（HTTP {}）{detail}",
                    status.as_u16()
                )));
            }
            self.note_success();
            self.invalidate_comment_cache(illust_id);
            crate::logging::write(
                "INFO",
                "comment",
                &format!("发布评论成功 illust={illust_id} parent={parent_comment_id:?}"),
            );
            return Ok(());
        }
    }

    /// 删除自己发表的评论。接口固定在 v1，且请求必须带 `X-User-Id`。
    pub async fn delete_comment(&self, comment_id: i64) -> AppResult<()> {
        let endpoint = format!("{API_BASE}/v1/illust/comment/delete");
        let form = vec![("comment_id", comment_id.to_string())];
        let user_id = self.comment_user_id().await?;
        let mut auth_retried = false;
        loop {
            self.ensure_online_ready()?;
            self.throttle_online().await;
            let token = self.access_token().await?;
            let response = stamp(self.http.post(&endpoint))
                .bearer_auth(token)
                .header("X-User-Id", user_id.as_str())
                .form(&form)
                .timeout(REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(|error| AppError::internal(format!("评论删除请求失败：{error}")))?;

            let status = response.status();
            if status == reqwest::StatusCode::UNAUTHORIZED && !auth_retried {
                auth_retried = true;
                self.invalidate_token();
                continue;
            }
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(AppError::new(
                    "AUTH",
                    "Pixiv 登录已失效，请在设置里更新 Refresh Token",
                ));
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(AppError::internal(
                    "Pixiv 拒绝评论删除（HTTP 403）：只能删除自己的评论",
                ));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.note_rate_limited();
                self.note_blocked(60);
                return Err(AppError::internal(
                    "Pixiv 接口限流（HTTP 429），已暂停在线请求 60 秒",
                ));
            }
            if !status.is_success() {
                let body: Value = response.json().await.unwrap_or(Value::Null);
                let message = body
                    .pointer("/error/message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty());
                let detail = message
                    .map(|message| format!("：{message}"))
                    .unwrap_or_default();
                return Err(AppError::internal(format!(
                    "评论删除失败（HTTP {}）{detail}",
                    status.as_u16()
                )));
            }
            self.note_success();
            self.invalidate_all_comment_caches();
            crate::logging::write(
                "INFO",
                "comment",
                &format!("删除评论成功 comment={comment_id}"),
            );
            return Ok(());
        }
    }

    /// 收藏状态改变后清掉详情与收藏列表缓存，避免下次进页面还是旧状态。
    fn invalidate_bookmark_cache(&self, illust_id: i64) {
        let detail = format!("{API_BASE}/v1/illust/detail?illust_id={illust_id}");
        if let Ok(mut guard) = self.api_cache.lock() {
            guard.remove(&detail);
            guard.retain(|key, _| !key.contains("/v1/user/bookmarks/illust"));
        }
    }

    /// `/v1/user/follow/detail`：比 `user_detail.is_followed` 更权威的关注状态。
    async fn user_follow_state(&self, user_id: i64) -> Option<bool> {
        let url = format!("{API_BASE}/v1/user/follow/detail?user_id={user_id}");
        let value = self.api_get_online(&url).await.ok()?;
        value
            .pointer("/follow_detail/is_followed")
            .and_then(Value::as_bool)
    }

    /// 关注 / 取消关注作者（公开关注）。
    pub async fn set_follow(&self, user_id: i64, follow: bool) -> AppResult<()> {
        let action = if follow { "add" } else { "delete" };
        // Pixiv 的取消关注只接受 user_id；带 restrict 会被当成非法参数。
        let mut form = vec![("user_id", user_id.to_string())];
        if follow {
            form.push(("restrict", "public".to_string()));
        }
        let mut auth_retried = false;
        loop {
            self.ensure_online_ready()?;
            self.throttle_online().await;
            let token = self.access_token().await?;
            let response = stamp(
                self.http
                    .post(format!("{API_BASE}/v1/user/follow/{action}")),
            )
            .bearer_auth(token)
            .form(&form)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|error| AppError::internal(format!("关注请求失败：{error}")))?;

            let status = response.status();
            if status == reqwest::StatusCode::UNAUTHORIZED && !auth_retried {
                auth_retried = true;
                self.invalidate_token();
                continue;
            }
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Err(AppError::new(
                    "AUTH",
                    "Pixiv 登录已失效，请在设置里更新 Refresh Token",
                ));
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(AppError::internal(
                    "Pixiv 拒绝关注操作（HTTP 403）：可能被风控，稍后再试",
                ));
            }
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.note_rate_limited();
                self.note_blocked(60);
                return Err(AppError::internal(
                    "Pixiv 接口限流（HTTP 429），已暂停在线请求 60 秒",
                ));
            }
            if !status.is_success() {
                // 把服务端错误文字带出来，避免只看到 400/403 无从排查
                let body: Value = response.json().await.unwrap_or(Value::Null);
                let message = body
                    .pointer("/error/message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .filter(|message| !message.is_empty());
                let detail = message
                    .map(|message| format!("：{message}"))
                    .unwrap_or_default();
                return Err(AppError::internal(format!(
                    "关注失败（HTTP {}）{detail}",
                    status.as_u16()
                )));
            }
            // Pixiv 有时用 HTTP 200 带 error 体返回业务失败，必须看一眼
            let body: Value = response.json().await.unwrap_or(Value::Null);
            if let Some(message) = body
                .pointer("/error/message")
                .or_else(|| body.get("message"))
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty())
            {
                return Err(AppError::internal(format!("关注失败：{message}")));
            }
            self.note_success();
            self.invalidate_user_detail(user_id);
            return Ok(());
        }
    }

    /// `/v1/user/following`：当前账号关注的作者列表。
    ///
    /// `restrict=private` 是「私密关注」，只有自己能读。
    pub async fn user_following(
        &self,
        user_id: i64,
        restrict: &str,
        next_url: Option<&str>,
    ) -> AppResult<OnlineUserPage> {
        let url = next_url.map(str::to_string).unwrap_or_else(|| {
            format!(
                "{API_BASE}/v1/user/following?user_id={user_id}&restrict={restrict}&filter=for_android"
            )
        });
        self.user_page(&url).await
    }

    pub async fn tag_suggestions(&self, url: &str) -> AppResult<Vec<(String, Option<String>)>> {
        let value = self.api_get_online(url).await?;
        parse_tag_suggestions(&value)
    }

    pub async fn user_page(&self, url: &str) -> AppResult<OnlineUserPage> {
        let value = self.api_get_online(url).await?;
        // `/v1/user/following` 的响应字段是 `user_previews`（每项含 user / illusts），
        // 不是 `users`。两者都兼容，避免 Pixiv 改版或旧缓存响应差异。
        let items = value
            .get("user_previews")
            .and_then(Value::as_array)
            .or_else(|| value.get("users").and_then(Value::as_array))
            .map(|list| list.iter().filter_map(parse_following_user).collect())
            .unwrap_or_default();
        let next = value
            .get("next_url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(str::to_string);
        Ok(OnlineUserPage { items, next })
    }

    async fn online_user_detail_body(&self, user_id: i64) -> AppResult<Value> {
        let url = format!("{API_BASE}/v1/user/detail?user_id={user_id}&filter=for_android");
        self.api_get_online(&url).await
    }

    /// 用户详情：名字、头像、简介、作品/关注数、是否已关注。
    pub async fn user_detail(&self, user_id: i64) -> AppResult<OnlineUser> {
        let value = self.online_user_detail_body(user_id).await?;
        let user = value
            .get("user")
            .ok_or_else(|| AppError::not_found("找不到这个用户"))?;
        Ok(OnlineUser {
            user_id,
            name: user
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            // 头像字段偶有缺失：按 170 → medium → 16 依次回退，
            // 不要让一个空字段把整个头像位置变成空白
            avatar: user
                .get("profile_image_urls")
                .and_then(pick_avatar_url)
                .map(str::to_string),
            comment: user
                .get("comment")
                .and_then(Value::as_str)
                .map(str::to_string),
            total_manga: value.pointer("/profile/total_manga").and_then(Value::as_i64),
            total_illusts: value
                .pointer("/profile/total_illusts")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            total_follows: value
                .pointer("/profile/total_follow_users")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            is_followed: match self.user_follow_state(user_id).await {
                Some(state) => state,
                None => user
                    .get("is_followed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
        })
    }

    /// 作品详情：查看器要的多页大图、描述、标签。
    pub async fn online_detail(&self, illust_id: i64, refresh: bool) -> AppResult<OnlineDetail> {
        let url = format!("{API_BASE}/v1/illust/detail?illust_id={illust_id}");
        if refresh {
            if let Ok(mut cache) = self.api_cache.lock() {
                cache.remove(&url);
            }
        }
        let value = self.api_get_online(&url).await?;
        let illust = value
            .get("illust")
            .ok_or_else(|| AppError::not_found("作品不存在或已删除"))?;

        let (image_urls, original_urls) = page_urls(illust);

        let tags = illust
            .get("tags")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let name = item.get("name").and_then(Value::as_str)?.to_string();
                        let translated_name = item
                            .get("translated_name")
                            .and_then(Value::as_str)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string);
                        Some(IllustTag {
                            name,
                            translated_name,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(OnlineDetail {
            illust_id: illust
                .get("id")
                .and_then(Value::as_i64)
                .unwrap_or(illust_id),
            title: illust
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            description: illust
                .get("caption")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            author_id: illust
                .pointer("/user/id")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            author_name: illust
                .pointer("/user/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            author_avatar: illust
                .pointer("/user/profile_image_urls")
                .and_then(pick_avatar_url)
                .map(str::to_string),
            create_date: illust
                .get("create_date")
                .and_then(Value::as_str)
                .map(str::to_string),
            page_count: page_count(illust),
            width: illust.get("width").and_then(Value::as_i64),
            height: illust.get("height").and_then(Value::as_i64),
            ai_type: illust
                .get("illust_ai_type")
                .and_then(Value::as_i64)
                .unwrap_or(1),
            artwork_type: artwork_type(illust),
            is_ugoira: artwork_type(illust) == ArtworkType::Ugoira,
            is_r18: illust
                .get("x_restrict")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                > 0,
            tags,
            thumbnail_urls: thumbnail_urls(illust),
            image_urls,
            original_urls,
            total_view: illust.get("total_view").and_then(Value::as_i64).unwrap_or(0),
            total_bookmarks: illust
                .get("total_bookmarks")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
    }

    /// 一页评论。offset 为页偏移（0 起，步长 20）。
    ///
    /// 2024 年 4 月起 Pixiv 把作品评论接口从 `/v1/illust/comments` 迁到
    /// `/v3/illust/comments`，v1/v2 都返回 404：这里 v3 优先，只有 404
    /// 才回退 v1 兜底旧环境，仍失败则给出可读文案而不是「资源不存在」。
    pub async fn illust_comments(
        &self,
        illust_id: i64,
        offset: Option<i64>,
    ) -> AppResult<OnlineCommentPage> {
        let offset = offset.unwrap_or(0).max(0);
        let v3 =
            format!("{API_BASE}/v3/illust/comments?illust_id={illust_id}&offset={offset}&limit=20");
        match self.api_get_online(&v3).await {
            Ok(value) => Ok(parse_comment_page(&value)),
            Err(error) if error.code == "NOT_FOUND" => {
                let v1 = format!(
                    "{API_BASE}/v1/illust/comments?illust_id={illust_id}&offset={offset}&limit=20"
                );
                match self.api_get_online(&v1).await {
                    Ok(value) => Ok(parse_comment_page(&value)),
                    Err(second) if second.code == "NOT_FOUND" => Err(AppError::not_found(
                        "该作品的评论不可读取：可能已关闭评论、作品已删除或当前账号不可见",
                    )),
                    Err(second) => Err(second),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// 某条评论下的回复。v2 是当前 App 使用的版本；v1 仅兜底。
    pub async fn illust_comment_replies(
        &self,
        comment_id: i64,
        offset: Option<i64>,
    ) -> AppResult<OnlineCommentPage> {
        let offset = offset.unwrap_or(0).max(0);
        let v2 = format!(
            "{API_BASE}/v2/illust/comment/replies?comment_id={comment_id}&offset={offset}&limit=20"
        );
        match self.api_get_online(&v2).await {
            Ok(value) => Ok(parse_comment_page(&value)),
            Err(error) if error.code == "NOT_FOUND" => {
                let v1 = format!(
                    "{API_BASE}/v1/illust/comment/replies?comment_id={comment_id}&offset={offset}&limit=20"
                );
                match self.api_get_online(&v1).await {
                    Ok(value) => Ok(parse_comment_page(&value)),
                    Err(second) if second.code == "NOT_FOUND" => Err(AppError::not_found(
                        "该评论的回复不可读取：可能已删除或当前账号不可见",
                    )),
                    Err(second) => Err(second),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// 相关作品，复用在线列表解析。
    pub async fn illust_related(&self, illust_id: i64, next: Option<&str>) -> AppResult<OnlinePage> {
        let url = match next {
            Some(next) if next.starts_with("https://app-api.pixiv.net/") => next.to_string(),
            _ => format!("{API_BASE}/v2/illust/related?illust_id={illust_id}&filter=for_android"),
        };
        self.online_feed(&url).await
    }
}

fn parse_tag_suggestions(value: &Value) -> AppResult<Vec<(String, Option<String>)>> {
    let tags = value["tags"]
        .as_array()
        .ok_or_else(|| AppError::invalid("标签候选响应格式异常"))?;
    Ok(tags
        .iter()
        .filter_map(|tag| {
            let name = tag["name"].as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let translation = tag["translated_name"].as_str().map(str::to_owned);
            Some((name.to_owned(), translation))
        })
        .take(8)
        .collect())
}

/// 同时接受关注预览与扁平用户。封面随当前页返回。
pub(crate) fn parse_following_user(value: &Value) -> Option<OnlineUserBrief> {
    let user = value.get("user").unwrap_or(value);
    let user_id = user.get("id").and_then(Value::as_i64)?;
    let covers = value
        .get("illusts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|illust| {
            let images = illust.get("image_urls")?;
            let url = ["square_medium", "medium", "large"]
                .iter()
                .filter_map(|key| images.get(key).and_then(Value::as_str))
                .find(|url| !url.is_empty())?;
            Some(OnlineUserCover {
                url: url.to_string(),
                ai_type: illust
                    .get("illust_ai_type")
                    .and_then(Value::as_i64)
                    .unwrap_or(1),
                is_r18: illust
                    .get("x_restrict")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    > 0,
            })
        })
        .take(3)
        .collect();
    Some(OnlineUserBrief {
        user_id,
        name: user
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        avatar: user
            .get("profile_image_urls")
            .and_then(pick_avatar_url)
            .map(str::to_string),
        comment: user
            .get("comment")
            .and_then(Value::as_str)
            .map(str::to_string),
        is_followed: value
            .get("is_followed")
            .and_then(Value::as_bool)
            .or_else(|| user.get("is_followed").and_then(Value::as_bool))
            .unwrap_or(true),
        covers,
    })
}

/// 头像地址回退：优先 170px，其次 medium，最后 16px。
fn pick_avatar_url(images: &Value) -> Option<&str> {
    ["px_170x170", "medium", "px_16x16"]
        .iter()
        .find_map(|key| images.get(key).and_then(Value::as_str))
        .filter(|url| !url.is_empty())
}

fn discovery_batch_number(cursor: &str) -> Option<u64> {
    cursor.strip_prefix(DISCOVERY_BATCH_PREFIX)?.parse().ok()
}

fn discovery_page_link(base: &reqwest::Url, link: &str, mode: &str) -> Option<reqwest::Url> {
    let mut url = base.join(link).ok()?;
    if url.origin() != base.origin()
        || url.path() != base.path()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let has_mode = {
        let mut modes = url.query_pairs().filter(|(key, _)| key == "mode");
        match modes.next() {
            Some((_, value)) if value == mode && modes.next().is_none() => true,
            Some(_) => return None,
            None => false,
        }
    };
    if !has_mode {
        url.query_pairs_mut().append_pair("mode", mode);
    }
    url.set_fragment(None);
    Some(url)
}

fn discovery_request_url(mode: &str, cursor: Option<&str>) -> AppResult<reqwest::Url> {
    let mut url = reqwest::Url::parse(DISCOVERY_URL)
        .map_err(|error| AppError::internal(format!("Pixiv 发现地址无效：{error}")))?;
    match cursor {
        Some(cursor) if discovery_batch_number(cursor).is_none() => {
            discovery_page_link(&url, cursor, mode)
                .ok_or_else(|| AppError::invalid("Pixiv 发现续页地址无效"))
        }
        _ => {
            url.query_pairs_mut()
                .append_pair("mode", mode)
                .append_pair("limit", "60")
                .append_pair("lang", "zh");
            Ok(url)
        }
    }
}

fn parse_discovery(
    body: &Value,
    requested: &reqwest::Url,
    mode: &str,
    cursor: Option<&str>,
) -> AppResult<OnlinePage> {
    let rows = ["/thumbnails/illust", "/illusts", "/items", "/artworks"]
        .iter()
        .find_map(|pointer| body.pointer(pointer).and_then(Value::as_array))
        .ok_or_else(|| AppError::internal("Pixiv 发现响应中缺少作品列表，请稍后重试"))?;
    let items: Vec<_> = rows.iter().filter_map(parse_web_illust).collect();
    if !rows.is_empty() && items.is_empty() {
        return Err(AppError::internal("无法识别 Pixiv 发现返回的作品，请稍后重试"));
    }
    let next = ["next", "nextUrl", "next_url"]
        .iter()
        .filter_map(|key| body.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter_map(|value| discovery_page_link(requested, value, mode))
        .find(|url| url != requested)
        .map(|url| url.to_string())
        .or_else(|| {
            // 发现接口也可能只返回一批作品。游标编号属于应用，下一次仍访问同一接口。
            if mode != "r18" || items.is_empty() {
                return None;
            }
            let batch = cursor.and_then(discovery_batch_number).unwrap_or(0);
            batch.checked_add(1).map(|next| format!("{DISCOVERY_BATCH_PREFIX}{next}"))
        });
    Ok(OnlinePage { items, next })
}

fn parse_web_illust(value: &Value) -> Option<OnlineIllust> {
    let id_value = value.get("id").or_else(|| value.get("illustId"))?;
    let illust_id = id_value
        .as_i64()
        .or_else(|| id_value.as_str()?.parse::<i64>().ok())?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let number = |key: &str| {
        value
            .get(key)
            .and_then(|item| {
                item.as_i64()
                    .or_else(|| item.as_str()?.parse::<i64>().ok())
            })
            .unwrap_or(0)
    };
    let [url_square, url_medium, url_large, url_original] = web_illust_image_urls(value, illust_id);
    let tags = value
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|tag| {
                    tag.as_str().map(str::to_string).or_else(|| {
                        tag.get("tag")
                            .or_else(|| tag.get("name"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Some(OnlineIllust {
        illust_id,
        title: text("title"),
        url_square,
        url_medium,
        url_large,
        url_original,
        width: number("width"),
        height: number("height"),
        page_count: number("pageCount").max(1),
        user_id: number("userId"),
        user_name: text("userName"),
        user_avatar: ["profileImageUrl", "userImage", "profile_image_url"]
            .iter()
            .find_map(|key| value.get(*key).and_then(Value::as_str))
            .filter(|url| !url.is_empty())
            .map(str::to_string),
        create_date: value
            .get("createDate")
            .or_else(|| value.get("create_date"))
            .and_then(Value::as_str)
            .map(str::to_string),
        ai_type: number("aiType").max(1),
        artwork_type: artwork_type(value),
        is_ugoira: artwork_type(value) == ArtworkType::Ugoira,
        is_r18: number("xRestrict") > 0,
        tags,
        total_view: number("viewCount"),
        total_bookmarks: number("bookmarkCount"),
        is_bookmarked: value
            .get("isBookmarked")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn web_illust_image_urls(value: &Value, illust_id: i64) -> [String; 4] {
    let image = |paths: &[&str]| {
        paths
            .iter()
            .filter_map(|path| value.pointer(path).and_then(Value::as_str))
            .find(|url| !url.is_empty())
    };
    let preview = image(&["/url", "/imageUrl", "/image_url"]);
    let square = image(&["/urls/square", "/image_urls/square_medium", "/urls/thumb"]).or(preview);
    let medium = image(&["/urls/medium", "/image_urls/medium"]);
    let large = image(&["/urls/large", "/image_urls/large", "/urls/regular"]);
    let original = image(&[
        "/urls/original",
        "/image_urls/original",
        "/meta_single_page/original_image_url",
    ]);
    let master = [preview, square, medium, large]
        .into_iter()
        .flatten()
        .find_map(|url| web_illust_master_path(url, illust_id));

    [
        square.or(medium).or(large).or(original).unwrap_or_default().to_owned(),
        medium
            .map(str::to_owned)
            .or_else(|| master.as_ref().map(|path| format!("https://i.pximg.net/c/540x540_70{path}")))
            .or_else(|| large.or(original).map(str::to_owned))
            .unwrap_or_default(),
        large
            .map(str::to_owned)
            .or_else(|| master.as_ref().map(|path| format!("https://i.pximg.net{path}")))
            .or_else(|| original.map(str::to_owned))
            .unwrap_or_default(),
        original.unwrap_or_default().to_owned(),
    ]
}

/// 网页发现常只给裁切缩略图。Pixiv CDN 的标准路径含时间与作品编号，可据此访问同一页的 master 图。
fn web_illust_master_path(image: &str, illust_id: i64) -> Option<String> {
    let url = reqwest::Url::parse(image).ok()?;
    if url.scheme() != "https" || url.host_str() != Some("i.pximg.net") {
        return None;
    }
    let path = url.path();
    let path = path.strip_prefix("/c/")
        .and_then(|tail| tail.split_once('/').map(|(_, path)| path))
        .unwrap_or_else(|| path.trim_start_matches('/'));
    let (directory, filename) = path.strip_prefix("img-master/img/")
        .or_else(|| path.strip_prefix("custom-thumb/img/"))?
        .rsplit_once('/')?;
    let page_prefix = format!("{illust_id}_p");
    let (page, size) = filename.strip_prefix(&page_prefix)?.split_once('_')?;
    if page.is_empty() || !page.bytes().all(|byte| byte.is_ascii_digit())
        || !matches!(size, "square1200.jpg" | "master1200.jpg" | "custom1200.jpg")
    {
        return None;
    }
    Some(format!("/img-master/img/{directory}/{page_prefix}{page}_master1200.jpg"))
}

fn parse_online_page(value: &Value) -> OnlinePage {
    let items = value
        .get("illusts")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(parse_online_illust).collect())
        .unwrap_or_default();
    let next = value
        .get("next_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    OnlinePage { items, next }
}

fn parse_comment_page(value: &Value) -> OnlineCommentPage {
    let items = value
        .get("comments")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(parse_comment).collect())
        .unwrap_or_default();
    let next = value
        .get("next_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    OnlineCommentPage { items, next }
}

fn parse_comment(value: &Value) -> Option<OnlineComment> {
    let id = value.get("id")?.as_i64()?;
    let user = value.get("user");
    let stamp_url = value
        .pointer("/stamp/stamp_url")
        .and_then(Value::as_str)
        .map(str::to_string);
    let raw_comment = value
        .get("comment")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let comment = if raw_comment.trim().is_empty() && stamp_url.is_none() {
        // 既没有文字也没有表情：保留占位，避免空白行
        "[无可读内容]".to_string()
    } else {
        raw_comment
    };
    Some(OnlineComment {
        id,
        user_id: user.and_then(|u| u.get("id")).and_then(Value::as_i64).unwrap_or(0),
        user_name: user
            .and_then(|u| u.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        user_avatar: user
            // 评论里的 user 直接把 profile_image_urls 铺在顶层（不像详情嵌在 user.profile）。
            // v3 的头像在 profile_image_urls.medium，v1 是 px_50x50：依次兜住。
            .and_then(|u| {
                u.pointer("/profile_image_urls/medium")
                    .or_else(|| u.pointer("/profile_image_urls/px_50x50"))
                    .or_else(|| u.pointer("/profile/image_urls/px_50x50"))
            })
            .and_then(Value::as_str)
            .map(str::to_string),
        comment,
        date: value.get("date").and_then(Value::as_str).map(str::to_string),
        is_liked: value.get("is_liked").and_then(Value::as_bool).unwrap_or(false),
        like_count: value
            .get("like_count")
            .or_else(|| value.get("likes"))
            .and_then(Value::as_i64),
        stamp_url,
        has_replies: value
            .get("has_replies")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn parse_online_illust(value: &Value) -> Option<OnlineIllust> {
    let illust_id = value.get("id")?.as_i64()?;
    let images = value.get("image_urls");
    let image = |key: &str| {
        images
            .and_then(|urls| urls.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let user = value.get("user");
    let tags = value
        .get("tags")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|tag| tag.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Some(OnlineIllust {
        illust_id,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        url_square: image("square_medium"),
        url_medium: image("medium"),
        url_large: image("large"),
        url_original: [
            "/meta_single_page/original_image_url",
            "/meta_pages/0/image_urls/original",
            "/image_urls/original",
        ]
        .iter()
        .filter_map(|path| value.pointer(path).and_then(Value::as_str))
        .map(str::trim)
        .find(|url| !url.is_empty())
        .unwrap_or_default()
        .to_owned(),
        width: value.get("width").and_then(Value::as_i64).unwrap_or(0),
        height: value.get("height").and_then(Value::as_i64).unwrap_or(0),
        page_count: page_count(value),
        user_id: user
            .and_then(|data| data.get("id"))
            .and_then(Value::as_i64)
            .unwrap_or(0),
        user_name: user
            .and_then(|data| data.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        user_avatar: user
            .and_then(|data| data.get("profile_image_urls"))
            .and_then(pick_avatar_url)
            .map(str::to_string),
        create_date: value
            .get("create_date")
            .and_then(Value::as_str)
            .map(str::to_string),
        ai_type: value
            .get("illust_ai_type")
            .and_then(Value::as_i64)
            .unwrap_or(1),
        artwork_type: artwork_type(value),
        is_ugoira: artwork_type(value) == ArtworkType::Ugoira,
        is_r18: value
            .get("x_restrict")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            > 0,
        tags,
        total_view: value.get("total_view").and_then(Value::as_i64).unwrap_or(0),
        total_bookmarks: value
            .get("total_bookmarks")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        is_bookmarked: value
            .get("is_bookmarked")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}
