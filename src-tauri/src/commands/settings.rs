use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::commands::{browse, download};
use crate::error::{AppError, AppResult};
use crate::models::{
    AccountView, OnlineContentFilterUpdate, OnlineContentFilters, SettingsInput, SettingsView,
};
use crate::net::pixiv::web_session_user_id;
use crate::platform::{credentials, paths};
use zeroize::Zeroizing;

const DEFAULT_SYNC_DELAY_MS: u32 = 200;
/// 图片同时下载数默认值：保守起步，设置面板可调（1–8）。
const DEFAULT_IMAGE_CONCURRENCY: u32 = 2;
const DEFAULT_THUMBNAIL_SIZE: u32 = 400;
/// 在线浏览图片并发默认值。
///
/// 测过：窄带代理下 8 路比 2 路更慢（多出来的 TLS 握手吃掉带宽），
/// 4 路是「宽带够快、窄带不排队」的折中值。
const DEFAULT_ONLINE_CONCURRENCY: u32 = 4;
/// 在线浏览的 API 请求间隔。比同步的 200ms 保守：
/// 在线面会连续拉列表 + 详情，太密容易被 Pixiv 判成异常客户端。
const DEFAULT_ONLINE_API_DELAY_MS: u32 = 600;
/// 在线列表缩略图默认中图（540px）：省流量，也不至于糊。
const DEFAULT_ONLINE_PREVIEW_QUALITY: &str = "medium";
/// 在线查看器默认大图（1200px）。原图动辄十几 MB，要用户自己开。
const DEFAULT_ONLINE_DETAIL_QUALITY: &str = "large";

fn normalize_preview_quality(value: Option<&str>) -> String {
    match value {
        Some("large") => "large",
        Some("original") => "original",
        _ => DEFAULT_ONLINE_PREVIEW_QUALITY,
    }
    .to_string()
}

fn normalize_detail_quality(value: Option<&str>) -> String {
    match value {
        Some("original") => "original",
        _ => DEFAULT_ONLINE_DETAIL_QUALITY,
    }
    .to_string()
}
pub const SETTINGS_FILE_NAME: &str = "settings.json";

/// 一个 Pixiv 账号：各自独立的 refresh token 与网页会话。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct AccountFile {
    id: String,
    name: String,
    #[serde(skip_serializing)]
    refresh_token: String,
    #[serde(skip_serializing)]
    web_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protected_login: Option<String>,
    online_content_filters: OnlineContentFilters,
    /// Pixiv 用户 ID，由网页登录或成功换票补齐。
    #[serde(default)]
    user_id: Option<i64>,
}

/// `data_dir/settings.json` 的落盘结构。
///
/// 旧项目把这些塞在 `.env`（`IMAGE_SOURCE_DIR` 等）；新项目统一用 JSON，
/// 免得再绕一层环境变量解析。字段全是 Option，缺省即「没配过」。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SettingsFile {
    image_source_dir: Option<String>,
    #[serde(skip_serializing)]
    refresh_token: Option<String>,
    /// 兼容旧版单账号和单独保存的网页会话。
    #[serde(skip_serializing)]
    web_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protected_login: Option<String>,
    /// 多账号列表；旧配置没有该字段，读到时由 `ensure_accounts` 迁移
    accounts: Option<Vec<AccountFile>>,
    /// 当前账号 id；缺失或指向已删除账号时回退到列表第一个
    active_account_id: Option<String>,
    mode: Option<String>,
    proxy: Option<String>,
    sync_delay_ms: Option<u32>,
    image_concurrency: Option<u32>,
    image_mirror: Option<String>,
    online_image_quality: Option<String>,
    online_preview_quality: Option<String>,
    online_detail_quality: Option<String>,
    online_concurrency: Option<u32>,
    online_api_delay_ms: Option<u32>,
    online_cache_mb: Option<u32>,
    theme: Option<String>,
    safe_mode: Option<bool>,
    thumbnail_size: Option<u32>,
    check_update_on_start: Option<bool>,
    skipped_version: Option<String>,
    #[serde(default)]
    online_auto_download_on_bookmark: Option<bool>,
    ugoira_webm: Option<bool>,
    ffmpeg_dir: Option<String>,
}

fn settings_path() -> AppResult<PathBuf> {
    Ok(paths::data_dir()?.join(SETTINGS_FILE_NAME))
}

// 每个账号的 token 和网页会话一起加密。换机后无法解密的记录保留密文，
// 这样改主题、切换账号等无关操作不会抹掉原机器上的登录信息。
fn unlock_login(value: &str) -> Option<(Option<String>, Option<String>)> {
    let bytes = credentials::open(value)?;
    serde_json::from_slice(&bytes).ok()
}

fn seal_login(token: Option<&str>, session: Option<&str>, target: &mut Option<String>) -> AppResult<()> {
    if token.is_none_or(str::is_empty) && session.is_none_or(str::is_empty) {
        return Ok(());
    }
    let bytes = Zeroizing::new(serde_json::to_vec(&(token, session))
        .map_err(|_| AppError::internal("无法编码登录凭据，设置未保存。"))?);
    *target = Some(credentials::seal(&bytes)?);
    Ok(())
}

fn read_file() -> AppResult<SettingsFile> {
    let path = settings_path()?;
    if !path.try_exists()? {
        return Ok(SettingsFile::default());
    }
    load_settings(&path, &path)
}

/// 从旧目录首次导入时，直接生成加密配置，旧版文件由原应用管理。
pub(crate) fn seed_from(source: &Path, target: &Path) -> AppResult<()> {
    let _guard = lock_settings_io();
    if !target.try_exists()? && source.is_file() {
        load_settings(source, target)?;
    }
    Ok(())
}

fn load_settings(source: &Path, target: &Path) -> AppResult<SettingsFile> {
    let raw = Zeroizing::new(std::fs::read_to_string(source)?);
    // 错误文本可能包含输入值。保留原件，只报告位置，避免日志或备份再留一份凭据。
    let mut file: SettingsFile = serde_json::from_str(&raw).map_err(|error| {
        AppError::internal(format!(
            "设置文件 {} 第 {} 行第 {} 列解析失败，原文件已保留。",
            source.display(), error.line(), error.column()
        ))
    })?;
    let mut migrate = file.refresh_token.is_some() || file.web_session.is_some();
    if let Some(value) = &file.protected_login {
        if migrate {
            return Err(AppError::invalid("设置中存在两份登录凭据，原文件已保留。"));
        }
        if let Some((token, session)) = unlock_login(value) {
            file.refresh_token = token;
            file.web_session = session;
            file.protected_login = None;
        }
    }
    for account in file.accounts.iter_mut().flatten() {
        let plaintext = !account.refresh_token.is_empty() || account.web_session.is_some();
        migrate |= plaintext;
        if let Some(value) = &account.protected_login {
            if plaintext {
                return Err(AppError::invalid("账号中存在两份登录凭据，原文件已保留。"));
            }
            if let Some((token, session)) = unlock_login(value) {
                account.refresh_token = token.unwrap_or_default();
                account.web_session = session;
                account.protected_login = None;
            }
        }
    }
    if ensure_accounts(&mut file) || migrate || source != target {
        write_settings(target, &file)?;
    }
    Ok(file)
}

fn write_file(file: &SettingsFile) -> AppResult<()> {
    write_settings(&settings_path()?, file)
}

fn write_settings(path: &Path, file: &SettingsFile) -> AppResult<()> {
    let mut disk = file.clone();
    seal_login(disk.refresh_token.as_deref(), disk.web_session.as_deref(), &mut disk.protected_login)?;
    for account in disk.accounts.iter_mut().flatten() {
        seal_login(Some(&account.refresh_token), account.web_session.as_deref(), &mut account.protected_login)?;
    }
    let parent = path.parent().ok_or_else(|| AppError::internal("设置目录无效"))?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &disk)
        .map_err(|_| AppError::internal("写入设置失败，原文件已保留。"))?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// settings.json 的读改写串行化。
///
/// 自动 token 轮换、设置页保存、网页登录写回都会 read-modify-write，
/// 不加锁时后写的会盖掉先写的结果。
static SETTINGS_IO: Mutex<()> = Mutex::new(());

fn lock_settings_io() -> std::sync::MutexGuard<'static, ()> {
    SETTINGS_IO
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// 把旧的单 token 配置迁移成账号列表；幂等。返回是否有改动。
///
/// 迁移成功后清空旧字段：它们只是迁移来源，继续保留会让「当前账号」和
/// 旧字段两处 token 各自为政。
fn ensure_accounts(file: &mut SettingsFile) -> bool {
    let mut changed = false;
    if file.accounts.is_none() {
        file.accounts = Some(Vec::new());
        changed = true;
    }

    let accounts_empty = file
        .accounts
        .as_ref()
        .map_or(true, |accounts| accounts.is_empty());
    if accounts_empty {
        // 兜底读旧字段：token 可能带首尾空白，交给 non_empty 统一清洗
        if let Some(token) = non_empty(file.refresh_token.take()) {
            let web_session = non_empty(file.web_session.take());
            file.accounts
                .get_or_insert_with(Vec::new)
                .push(AccountFile {
                    id: "a1".to_string(),
                    name: "账号 1".to_string(),
                    refresh_token: token,
                    web_session,
                    protected_login: None,
                    online_content_filters: OnlineContentFilters::default(),
                    user_id: None,
                });
            changed = true;
        }
    }

    // active 指向不存在的账号时回退第一个；没有账号则置空
    let active_ok = file
        .active_account_id
        .as_deref()
        .map(|id| {
            file.accounts
                .as_ref()
                .map_or(false, |accounts| accounts.iter().any(|account| account.id == id))
        })
        .unwrap_or(false);
    if !active_ok {
        let first = file
            .accounts
            .as_ref()
            .and_then(|accounts| accounts.first())
            .map(|account| account.id.clone());
        if file.active_account_id != first {
            file.active_account_id = first;
            changed = true;
        }
    }
    changed
}

fn active_account(file: &SettingsFile) -> Option<&AccountFile> {
    let id = file.active_account_id.as_deref()?;
    file.accounts
        .as_ref()?
        .iter()
        .find(|account| account.id == id)
}

fn active_account_mut(file: &mut SettingsFile) -> Option<&mut AccountFile> {
    let id = file.active_account_id.clone()?;
    file.accounts
        .as_mut()?
        .iter_mut()
        .find(|account| account.id == id)
}

/// 仅在没有当前账号时回退到旧字段，避免解密失败时串用旧账号。
fn current_token(file: &SettingsFile) -> Option<String> {
    match active_account(file) {
        Some(account) => non_empty(Some(account.refresh_token.clone())),
        None => non_empty(file.refresh_token.clone()),
    }
}

fn account_web_session(account: &AccountFile) -> Option<&str> {
    let session = account.web_session.as_deref()?.trim();
    let known_owner_differs = account
        .user_id
        .zip(web_session_user_id(session))
        .is_some_and(|(id, owner)| id != owner);
    (!session.is_empty() && !known_owner_differs).then_some(session)
}

fn current_web_session(file: &SettingsFile) -> Option<String> {
    match active_account(file) {
        Some(account) => account_web_session(account).map(str::to_owned),
        None => non_empty(file.web_session.clone()),
    }
}

/// 现有账号里找最大 `a{n}`，下一个用 n + 1。
fn next_account_id(accounts: &[AccountFile]) -> String {
    let max = accounts
        .iter()
        .filter_map(|account| account.id.strip_prefix('a'))
        .filter_map(|rest| rest.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    format!("a{}", max + 1)
}

fn account_number(id: &str) -> &str {
    id.strip_prefix('a').unwrap_or("1")
}

/// 追加一个账号，返回新 id；`name` 为空时用「账号 {n}」。
fn push_account(
    accounts: &mut Vec<AccountFile>,
    refresh_token: String,
    web_session: Option<String>,
    name: Option<String>,
    user_id: Option<i64>,
) -> String {
    let id = next_account_id(accounts);
    let name = non_empty(name).unwrap_or_else(|| format!("账号 {}", account_number(&id)));
    accounts.push(AccountFile {
        id: id.clone(),
        name,
        refresh_token,
        web_session,
        protected_login: None,
        online_content_filters: OnlineContentFilters::default(),
        user_id,
    });
    id
}

/// 把网页会话写进当前账号；没有账号时退回旧字段，避免丢失最后一次会话。
fn set_current_web_session(file: &mut SettingsFile, session: Option<String>) {
    if active_account(file).is_some() {
        if let Some(account) = active_account_mut(file) {
            account.web_session = session;
        }
    } else {
        file.web_session = session;
    }
}

fn to_view(file: &SettingsFile) -> SettingsView {
    SettingsView {
        has_token: current_token(file).is_some(),
        active_account_id: file.active_account_id.clone(),
        online_content_filters: active_account(file)
            .map(|account| account.online_content_filters)
            .unwrap_or_default(),
        image_source_dir: file.image_source_dir.clone(),
        mode: file.mode.clone().unwrap_or_else(|| "system".to_string()),
        proxy: file.proxy.clone(),
        sync_delay_ms: file.sync_delay_ms.unwrap_or(DEFAULT_SYNC_DELAY_MS),
        image_concurrency: file
            .image_concurrency
            .unwrap_or(DEFAULT_IMAGE_CONCURRENCY)
            .clamp(1, 8),
        image_mirror: file.image_mirror.clone(),
        thumbnail_size: file.thumbnail_size.unwrap_or(DEFAULT_THUMBNAIL_SIZE),
        online_image_quality: match file.online_image_quality.as_deref() {
            Some("large") => "large".to_string(),
            _ => "medium".to_string(),
        },
        has_web_session: current_web_session(file).is_some(),
        // 老配置只有一档 online_image_quality：把它当列表画质，详情仍用默认大图
        online_preview_quality: normalize_preview_quality(
            file.online_preview_quality
                .as_deref()
                .or(file.online_image_quality.as_deref()),
        ),
        online_detail_quality: normalize_detail_quality(file.online_detail_quality.as_deref()),
        online_concurrency: file
            .online_concurrency
            .unwrap_or(DEFAULT_ONLINE_CONCURRENCY)
            .clamp(1, 8),
        online_cache_mb: file.online_cache_mb.unwrap_or(512).clamp(64, 65536),
        online_api_delay_ms: file
            .online_api_delay_ms
            .unwrap_or(DEFAULT_ONLINE_API_DELAY_MS)
            .clamp(200, 2000),
        safe_mode: file.safe_mode.unwrap_or(false),
        theme: file.theme.clone().unwrap_or_else(|| "system".to_string()),
        check_update_on_start: file.check_update_on_start.unwrap_or(true),
        skipped_version: file.skipped_version.clone(),
        online_auto_download_on_bookmark: file.online_auto_download_on_bookmark.unwrap_or(false),
        ugoira_webm: file.ugoira_webm.unwrap_or(false),
        ffmpeg_dir: file.ffmpeg_dir.clone(),
    }
}

/// 扫描与「收藏订阅」下载共用的图片目录。没配置时返回 None。
pub fn image_source_dir() -> AppResult<Option<String>> {
    let _guard = lock_settings_io();
    Ok(non_empty(read_file()?.image_source_dir))
}

/// 当前激活的账号 ID（多账号队列与同步节点隔离用）。
pub fn active_account_id() -> AppResult<Option<String>> {
    let _guard = lock_settings_io();
    Ok(non_empty(read_file()?.active_account_id))
}

pub(super) fn ffmpeg_dir() -> AppResult<Option<String>> {
    let _guard = lock_settings_io();
    Ok(non_empty(read_file()?.ffmpeg_dir))
}

/// 供其它模块读取当前配置（网络客户端等）。
pub fn view() -> AppResult<SettingsView> {
    let _guard = lock_settings_io();
    Ok(to_view(&read_file()?))
}

/// 原始 refresh token，只给网络客户端用，不通过 IPC 暴露。
/// 优先当前账号；还没迁移的旧配置回退旧字段。
pub fn refresh_token() -> AppResult<Option<String>> {
    let _guard = lock_settings_io();
    let file = read_file()?;
    Ok(current_token(&file))
}

/// Pixiv 网页会话 cookie（PHPSESSID）。网页 ajax（discovery）只认这个，不认 App token。
pub fn web_session() -> AppResult<Option<String>> {
    let _guard = lock_settings_io();
    let file = read_file()?;
    Ok(current_web_session(&file))
}

/// 按发起换票时的 token 找回账号，即使当前账号已在请求期间切换。
pub fn record_account_refresh(
    expected: &str,
    rotated: Option<&str>,
    user_id: Option<i64>,
) -> AppResult<bool> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    if !apply_account_refresh(&mut file, expected, rotated, user_id) {
        return Ok(false);
    }
    write_file(&file)?;
    Ok(true)
}

fn apply_account_refresh(
    file: &mut SettingsFile,
    expected: &str,
    rotated: Option<&str>,
    user_id: Option<i64>,
) -> bool {
    let Some(account) = file.accounts.as_mut().and_then(|accounts| {
        accounts
            .iter_mut()
            .find(|account| account.refresh_token.trim() == expected)
    }) else {
        return false;
    };
    let mut changed = false;
    if let Some(user_id) = user_id.filter(|id| *id > 0 && Some(*id) != account.user_id) {
        account.user_id = Some(user_id);
        changed = true;
    }
    if let Some(token) = rotated.filter(|token| *token != expected) {
        account.refresh_token = token.to_owned();
        changed = true;
    }
    changed
}

/// 登录窗口打开前和写入前都需要确认仍是同一个本地账号。
pub(super) fn session_owner(id: &str) -> AppResult<Option<i64>> {
    let _guard = lock_settings_io();
    let file = read_file()?;
    let account = active_account(&file)
        .filter(|a| a.id == id && !a.refresh_token.trim().is_empty())
        .ok_or_else(|| AppError::invalid("当前账号已变更或尚未登录，请重新选择账号"))?;
    Ok(account.user_id.filter(|uid| *uid > 0))
}

fn replace_web_session(
    file: &mut SettingsFile,
    id: &str,
    uid: i64,
    session: &str,
) -> AppResult<()> {
    let account = active_account_mut(file)
        .filter(|a| a.id == id && a.user_id == Some(uid) && !a.refresh_token.trim().is_empty())
        .ok_or_else(|| AppError::invalid("当前账号已变更，未更新网页会话"))?;
    if web_session_user_id(session) != Some(uid) {
        return Err(AppError::invalid("网页登录账号不匹配，未更新网页会话"));
    }
    account.web_session = Some(session.to_owned());
    Ok(())
}

pub(super) fn update_web_session(id: &str, uid: i64, session: &str) -> AppResult<()> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    replace_web_session(&mut file, id, uid, session)?;
    write_file(&file)
}

/// 网页登录成功后一次性写回 refresh token 与网页会话，并成为当前账号。
///
/// 按 `user_id`（有的话）或 `refresh_token` 匹配已有账号：匹配到就更新，
/// 匹配不到就新增。这样重复登录同一账号只更新，不会堆出一串重复账号。
/// 返回写入后当前账号是否保存了网页会话。
pub fn save_web_login(
    refresh_token: &str,
    web_session: Option<&str>,
    user_id: Option<i64>,
    name: Option<&str>,
) -> AppResult<bool> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    let has_web_session = apply_web_login(&mut file, refresh_token, web_session, user_id, name)?;
    write_file(&file)?;
    Ok(has_web_session)
}

fn apply_web_login(
    file: &mut SettingsFile,
    refresh_token: &str,
    web_session: Option<&str>,
    user_id: Option<i64>,
    name: Option<&str>,
) -> AppResult<bool> {
    let token = non_empty(Some(refresh_token.to_string()))
        .ok_or_else(|| AppError::invalid("refresh token 不能为空"))?;
    let session = non_empty(web_session.map(str::to_string)).filter(|value| {
        user_id.is_some() && web_session_user_id(value) == user_id
    });
    let display_name = non_empty(name.map(str::to_string));

    let existing = file.accounts.as_deref().and_then(|accounts| {
        user_id
            .and_then(|id| accounts.iter().position(|account| account.user_id == Some(id)))
            .or_else(|| {
                accounts.iter().position(|account| {
                    (user_id.is_none() || account.user_id.is_none())
                        && account.refresh_token.trim() == token
                })
            })
    });

    let active_id = match existing {
        Some(index) => {
            let accounts = file.accounts.get_or_insert_with(Vec::new);
            let account = &mut accounts[index];
            if let Some(id) = user_id {
                account.user_id = Some(id);
            }
            if let Some(name) = display_name {
                account.name = name;
            }
            account.refresh_token = token;
            if session.is_some() {
                account.web_session = session;
            } else if account_web_session(account).is_none() {
                account.web_session = None;
            }
            account.id.clone()
        }
        None => {
            let accounts = file.accounts.get_or_insert_with(Vec::new);
            push_account(accounts, token, session, display_name, user_id)
        }
    };
    file.active_account_id = Some(active_id);
    Ok(current_web_session(file).is_some())
}

#[tauri::command]
pub fn get_settings() -> AppResult<SettingsView> {
    view()
}

fn apply_online_content_filters(
    file: &mut SettingsFile,
    update: OnlineContentFilterUpdate,
) -> AppResult<()> {
    let account = active_account_mut(file)
        .filter(|account| account.id == update.account_id)
        .ok_or_else(|| AppError::invalid("当前账号已切换，请重新应用筛选"))?;
    account.online_content_filters = update.filters;
    Ok(())
}

/// 把一次设置提交应用到 settings.json：读、改、写在同一把锁里完成，
/// 避免和换票轮换 / 网页登录写回互相覆盖。
fn apply_settings_input(input: SettingsInput) -> AppResult<(SettingsFile, bool)> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    // 只有这次真的提交了新 token 才触发「自动订阅自己」：
    // 改图片目录、主题等设置时不该反复请求 Pixiv。
    let token_saved = input.refresh_token.is_some();

    if let Some(value) = input.image_source_dir {
        file.image_source_dir = non_empty(Some(value));
    }
    // token 输入框现在只用于「添加账号」：粘贴新 token 就新增一条并切换过去。
    if let Some(value) = input.refresh_token {
        if let Some(token) = non_empty(Some(value)) {
            let known = file.accounts.as_deref().map_or(false, |accounts| {
                accounts
                    .iter()
                    .any(|account| account.refresh_token.trim() == token)
            });
            // 同一 token 再存一次不重复添加，也不切换当前账号
            if !known {
                let accounts = file.accounts.get_or_insert_with(Vec::new);
                let id = push_account(accounts, token, None, None, None);
                file.active_account_id = Some(id);
            }
        }
    }
    if let Some(value) = input.web_session {
        let locked = match active_account(&file) {
            Some(account) => account.protected_login.is_some(),
            None => file.protected_login.is_some(),
        };
        if locked {
            return Err(AppError::invalid("无法解密原有凭据，请通过网页登录重新添加账号。"));
        }
        set_current_web_session(&mut file, non_empty(Some(value)));
    }
    if let Some(value) = input.mode {
        file.mode = non_empty(Some(value));
    }
    if let Some(value) = input.proxy {
        file.proxy = non_empty(Some(value));
    }
    if let Some(value) = input.sync_delay_ms {
        file.sync_delay_ms = Some(value);
    }
    if let Some(value) = input.image_concurrency {
        file.image_concurrency = Some(value.clamp(1, 8));
    }
    if let Some(value) = input.image_mirror {
        file.image_mirror = non_empty(Some(value));
    }
    if let Some(value) = input.online_image_quality {
        file.online_image_quality = match value.as_str() {
            "large" => Some("large".to_string()),
            "medium" => Some("medium".to_string()),
            _ => file.online_image_quality,
        };
    }
    if let Some(value) = input.online_preview_quality {
        file.online_preview_quality = Some(normalize_preview_quality(Some(value.as_str())));
    }
    if let Some(value) = input.online_detail_quality {
        file.online_detail_quality = Some(normalize_detail_quality(Some(value.as_str())));
    }
    if let Some(value) = input.online_concurrency {
        file.online_concurrency = Some(value.clamp(1, 8));
    }
    if let Some(value) = input.online_cache_mb {
        if !(64..=65536).contains(&value) {
            return Err(AppError::invalid("在线缓存上限应为 64 至 65536 MB"));
        }
        file.online_cache_mb = Some(value);
    }
    if let Some(value) = input.online_api_delay_ms {
        file.online_api_delay_ms = Some(value.clamp(200, 2000));
    }
    if let Some(value) = input.safe_mode {
        file.safe_mode = Some(value);
    }
    if let Some(value) = input.theme {
        file.theme = non_empty(Some(value));
    }
    if let Some(value) = input.check_update_on_start {
        file.check_update_on_start = Some(value);
    }
    if let Some(value) = input.skipped_version {
        file.skipped_version = non_empty(Some(value));
    }
    if let Some(value) = input.ffmpeg_dir {
        file.ffmpeg_dir = non_empty(Some(value));
    }
    if let Some(value) = input.ugoira_webm {
        file.ugoira_webm = Some(value);
    }
    if let Some(value) = input.online_auto_download_on_bookmark {
        file.online_auto_download_on_bookmark = Some(value);
    }
    if let Some(update) = input.online_content_filters {
        apply_online_content_filters(&mut file, update)?;
    }

    write_file(&file)?;
    Ok((file, token_saved))
}

#[tauri::command]
pub async fn save_settings(app: tauri::AppHandle, input: SettingsInput) -> AppResult<SettingsView> {
    use tauri::Manager;

    let cache_limit = input.online_cache_mb;
    let (file, token_saved) = apply_settings_input(input)?;
    if let Some(mb) = cache_limit {
        app.state::<super::online::OnlineClient>().set_cache_limit(mb);
    }

    // 图片目录刚改过时，立刻把它加进 asset 协议白名单，
    // 否则新目录里的原图会显示为空白（缩略图在 data_dir，本来就放行）
    if let Some(dir) = file.image_source_dir.as_deref() {
        let _ = app.asset_protocol_scope().allow_directory(dir, true);
    }

    // token 保存成功后，把当前账号加进「收藏订阅」（私密收藏）。
    // 识别失败（token 无效 / 网络不通）静默跳过，不能让设置保存失败。
    if token_saved {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            browse::ensure_self_subscription(&app, None),
        )
        .await;
    }

    Ok(to_view(&file))
}

fn account_views(file: &SettingsFile) -> Vec<AccountView> {
    let active = file.active_account_id.as_deref();
    file.accounts
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|account| AccountView {
            id: account.id.clone(),
            name: account.name.clone(),
            pixiv_user_id: account.user_id,
            avatar_path: None,
            is_active: active == Some(account.id.as_str()),
            has_token: !account.refresh_token.trim().is_empty(),
            has_web_session: account_web_session(account).is_some(),
        })
        .collect()
}

/// 列出全部账号；当前账号由 `is_active` 标出，不返回 token 本身。
#[tauri::command]
pub fn list_accounts() -> AppResult<Vec<AccountView>> {
    let _guard = lock_settings_io();
    let file = read_file()?;
    let data_dir = paths::data_dir()?;
    let mut accounts = account_views(&file);
    for account in &mut accounts {
        account.avatar_path = account
            .pixiv_user_id
            .and_then(|id| download::cached_avatar_path(&data_dir, id));
    }
    Ok(accounts)
}

/// 切换当前账号。在线状态由前端负责清空（旧的 access token 不能带过去）。
#[tauri::command]
pub fn switch_account(id: String) -> AppResult<()> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    let exists = file
        .accounts
        .as_deref()
        .map_or(false, |accounts| accounts.iter().any(|account| account.id == id));
    if !exists {
        return Err(AppError::invalid("账号不存在"));
    }
    file.active_account_id = Some(id);
    write_file(&file)
}

/// 删除账号；至少保留一个。删掉当前账号时自动切到剩余第一个。
#[tauri::command]
pub fn remove_account(id: String) -> AppResult<()> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    let accounts = file.accounts.get_or_insert_with(Vec::new);
    let index = accounts
        .iter()
        .position(|account| account.id == id)
        .ok_or_else(|| AppError::invalid("账号不存在"))?;
    if accounts.len() <= 1 {
        return Err(AppError::invalid("至少保留一个账号"));
    }
    accounts.remove(index);
    if file.active_account_id.as_deref() == Some(id.as_str()) {
        file.active_account_id = accounts.first().map(|account| account.id.clone());
    }
    write_file(&file)
}

/// 改账号显示名；名字只影响设置页，不影响 Pixiv 账号本身。
#[tauri::command]
pub fn rename_account(id: String, name: String) -> AppResult<()> {
    let _guard = lock_settings_io();
    let mut file = read_file()?;
    let name = non_empty(Some(name)).ok_or_else(|| AppError::invalid("账号名不能为空"))?;
    let account = file
        .accounts
        .as_mut()
        .and_then(|accounts| accounts.iter_mut().find(|account| account.id == id))
        .ok_or_else(|| AppError::invalid("账号不存在"))?;
    account.name = name;
    write_file(&file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_network_mode_is_preserved() {
        for mode in ["direct", "proxy"] {
            let file = SettingsFile { mode: Some(mode.to_string()), ..Default::default() };
            assert_eq!(to_view(&file).mode, mode);
        }
    }

    #[test]
    fn view_falls_back_to_defaults() {
        let view = to_view(&SettingsFile::default());
        assert!(!view.has_token);
        assert!(view.image_source_dir.is_none());
        assert!(view.ffmpeg_dir.is_none());
        assert!(!view.ugoira_webm);
        assert_eq!(view.mode, "system");
        assert_eq!(view.sync_delay_ms, DEFAULT_SYNC_DELAY_MS);
        assert_eq!(view.image_concurrency, DEFAULT_IMAGE_CONCURRENCY);
        assert_eq!(view.thumbnail_size, DEFAULT_THUMBNAIL_SIZE);
        assert_eq!(view.online_cache_mb, 512);
        assert_eq!(view.theme, "system");
        assert!(view.check_update_on_start, "更新检查默认开启");
        assert!(!view.online_auto_download_on_bookmark);
        assert!(view.skipped_version.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn migrates_all_credentials_once_and_persists_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SETTINGS_FILE_NAME);
        std::fs::write(&path, r#"{
            "accounts":[
                {"id":"a1","refresh_token":"fixture-one","web_session":"11_cookie"},
                {"id":"a2","refresh_token":"fixture-two","web_session":"22_cookie"}
            ],"active_account_id":"a2","theme":"dark"
        }"#).unwrap();
        let first = load_settings(&path, &path).unwrap();
        assert_eq!(current_token(&first).as_deref(), Some("fixture-two"));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved.matches("dpapi:v1:").count(), 2);
        for field in ["fixture-", "_cookie", "refresh_token", "web_session"] {
            assert!(!saved.contains(field));
        }
        let mut file = load_settings(&path, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        assert_eq!(file.theme.as_deref(), Some("dark"));
        assert_eq!(current_web_session(&file).as_deref(), Some("22_cookie"));
        assert!(apply_account_refresh(&mut file, "fixture-one", Some("fixture-new"), Some(11)));
        file.active_account_id = Some("a1".into());
        write_settings(&path, &file).unwrap();
        let restored = load_settings(&path, &path).unwrap();
        assert_eq!(current_token(&restored).as_deref(), Some("fixture-new"));
        assert_eq!(current_web_session(&restored).as_deref(), Some("11_cookie"));
        assert!(!std::fs::read_to_string(&path).unwrap().contains("fixture-new"));
    }

    #[cfg(windows)]
    #[test]
    fn portable_seed_encrypts_before_writing_and_leaves_source_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("old.json");
        let target = dir.path().join(SETTINGS_FILE_NAME);
        let raw = r#"{"refresh_token":"legacy-fixture","web_session":"77_example"}"#;
        std::fs::write(&source, raw).unwrap();
        seed_from(&source, &target).unwrap();
        assert_eq!(std::fs::read_to_string(&source).unwrap(), raw);
        let saved = std::fs::read_to_string(&target).unwrap();
        assert!(!saved.contains("legacy-fixture") && !saved.contains("77_example"));
        let file = load_settings(&target, &target).unwrap();
        assert_eq!(current_token(&file).as_deref(), Some("legacy-fixture"));
        assert_eq!(current_web_session(&file).as_deref(), Some("77_example"));
        seed_from(&source, &target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), saved);
    }

    #[test]
    fn unreadable_login_survives_unrelated_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SETTINGS_FILE_NAME);
        let raw = r#"{"accounts":[{"id":"a1","protected_login":"dpapi:v1:AAAA"}],"active_account_id":"a1"}"#;
        std::fs::write(&path, raw).unwrap();
        let mut file = load_settings(&path, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        assert!(!to_view(&file).has_token);
        assert!(!to_view(&file).has_web_session);
        file.theme = Some("dark".into());
        write_settings(&path, &file).unwrap();
        let restored = load_settings(&path, &path).unwrap();
        assert_eq!(restored.theme.as_deref(), Some("dark"));
        assert_eq!(active_account(&restored).unwrap().protected_login.as_deref(), Some("dpapi:v1:AAAA"));
    }

    #[test]
    fn invalid_settings_leave_no_extra_plaintext_or_error_details() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SETTINGS_FILE_NAME);
        let raw = r#"{"refresh_token":"fixture-secret","accounts":"fixture-secret"}"#;
        std::fs::write(&path, raw).unwrap();
        let error = load_settings(&path, &path).unwrap_err();
        assert!(!error.message.contains("fixture-secret"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn content_filters_follow_the_active_account_after_reloading() {
        use crate::models::ContentFilter::{Hide, Only};

        let mut file = SettingsFile::default();
        apply_web_login(&mut file, "first", None, Some(11), None).unwrap();
        let filters = OnlineContentFilters {
            r18: Hide,
            ai: Only,
        };
        let update = OnlineContentFilterUpdate {
            account_id: "a1".to_string(),
            filters,
        };
        apply_online_content_filters(&mut file, update.clone()).unwrap();
        apply_web_login(&mut file, "second", None, Some(22), None).unwrap();
        assert!(apply_online_content_filters(&mut file, update).is_err());

        let saved = serde_json::to_string(&file).unwrap();
        let mut reloaded: SettingsFile = serde_json::from_str(&saved).unwrap();
        let second = to_view(&reloaded);
        assert_eq!(second.active_account_id.as_deref(), Some("a2"));
        assert_eq!(second.online_content_filters, OnlineContentFilters::default());
        reloaded.active_account_id = Some("a1".to_string());
        assert_eq!(to_view(&reloaded).online_content_filters, filters);
    }

    #[test]
    fn blank_paths_are_dropped() {
        assert_eq!(non_empty(Some("   ".to_string())), None);
        assert_eq!(
            non_empty(Some(" D:\\Pics ".to_string())),
            Some("D:\\Pics".to_string())
        );
    }

    #[test]
    fn token_only_counts_when_not_blank() {
        let mut file = SettingsFile::default();
        file.refresh_token = Some("   ".to_string());
        assert!(!to_view(&file).has_token);
        file.refresh_token = Some("abc".to_string());
        assert!(to_view(&file).has_token);
    }

    #[test]
    fn migrates_single_token_into_first_account() {
        let mut file = SettingsFile::default();
        file.refresh_token = Some(" token ".to_string());
        file.web_session = Some(" session ".to_string());

        assert!(ensure_accounts(&mut file), "首次迁移应报告改动");
        let accounts = file.accounts.as_ref().expect("accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, "a1");
        assert_eq!(accounts[0].name, "账号 1");
        assert_eq!(accounts[0].refresh_token, "token");
        assert_eq!(accounts[0].web_session.as_deref(), Some("session"));
        assert_eq!(file.active_account_id.as_deref(), Some("a1"));
        // 旧字段迁移后清空，避免两处 token 各自为政
        assert!(file.refresh_token.is_none());
        assert!(file.web_session.is_none());
        assert!(to_view(&file).has_token);
        assert!(to_view(&file).has_web_session);

        assert!(!ensure_accounts(&mut file), "迁移必须幂等");
    }

    #[test]
    fn empty_config_has_no_active_account() {
        let mut file = SettingsFile::default();
        assert!(ensure_accounts(&mut file));
        assert!(file.accounts.as_ref().unwrap().is_empty());
        assert!(file.active_account_id.is_none());
        assert!(!to_view(&file).has_token);
    }

    #[test]
    fn active_account_falls_back_to_first() {
        let mut file = SettingsFile {
            accounts: Some(vec![AccountFile {
                id: "a1".to_string(),
                name: "账号 1".to_string(),
                refresh_token: "t1".to_string(),
                web_session: None,
                protected_login: None,
                online_content_filters: OnlineContentFilters::default(),
                user_id: None,
            }]),
            active_account_id: Some("missing".to_string()),
            ..Default::default()
        };
        assert!(ensure_accounts(&mut file));
        assert_eq!(file.active_account_id.as_deref(), Some("a1"));
        assert_eq!(current_token(&file).as_deref(), Some("t1"));
    }

    #[test]
    fn old_settings_json_migrates_to_one_account() {
        let raw = r#"{"refresh_token":"legacy-token","web_session":"legacy-session","theme":"dark"}"#;
        let mut file: SettingsFile = serde_json::from_str(raw).expect("旧配置可解析");
        assert!(ensure_accounts(&mut file));

        // 其它设置项原样保留，token / 会话搬进账号
        assert_eq!(file.theme.as_deref(), Some("dark"));
        let accounts = file.accounts.as_ref().expect("accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].refresh_token, "legacy-token");
        assert_eq!(accounts[0].web_session.as_deref(), Some("legacy-session"));
        assert_eq!(file.active_account_id.as_deref(), Some("a1"));

        // 落盘后再次读回：新字段都在，旧字段已清空，二次启动不会再迁移
        let saved = serde_json::to_string(&file).expect("序列化");
        let mut parsed: SettingsFile = serde_json::from_str(&saved).expect("新配置可解析");
        assert_eq!(parsed.active_account_id.as_deref(), Some("a1"));
        assert_eq!(parsed.accounts.as_ref().map(|items| items.len()), Some(1));
        assert!(parsed.refresh_token.is_none());
        assert!(!ensure_accounts(&mut parsed), "二次启动不再迁移");
    }

    #[test]
    #[ignore = "会改 PIXMANAGER_DATA_DIR 与临时目录，手动跑：cargo test --lib read_file_migrates -- --ignored"]
    fn read_file_migrates_legacy_settings_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "pixmanager-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let previous = std::env::var_os("PIXMANAGER_DATA_DIR");
        // SAFETY: 这个测试带 #[ignore]，只单独运行，不会和其它读环境变量的测试并发
        unsafe { std::env::set_var("PIXMANAGER_DATA_DIR", &dir) };
        std::fs::write(
            dir.join(SETTINGS_FILE_NAME),
            r#"{"refresh_token":"legacy","theme":"dark"}"#,
        )
        .expect("写旧配置");

        let file = read_file().expect("读取旧配置");
        assert_eq!(file.active_account_id.as_deref(), Some("a1"));
        let accounts = file.accounts.as_ref().expect("accounts");
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].refresh_token, "legacy");

        // read_file 自己把迁移结果写回磁盘，下次启动不用再迁移
        let raw = std::fs::read_to_string(dir.join(SETTINGS_FILE_NAME)).expect("读回配置");
        let saved: SettingsFile = serde_json::from_str(&raw).expect("迁移后的配置可解析");
        assert!(saved.refresh_token.is_none());
        assert_eq!(saved.active_account_id.as_deref(), Some("a1"));
        assert_eq!(saved.theme.as_deref(), Some("dark"));

        match previous {
            Some(value) => unsafe { std::env::set_var("PIXMANAGER_DATA_DIR", value) },
            None => unsafe { std::env::remove_var("PIXMANAGER_DATA_DIR") },
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "会改 PIXMANAGER_DATA_DIR 与临时目录，手动跑：cargo test --lib account_commands_lifecycle -- --ignored"]
    fn account_commands_lifecycle_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "pixmanager-accounts-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let previous = std::env::var_os("PIXMANAGER_DATA_DIR");
        // SAFETY: 这个测试带 #[ignore]，只单独运行，不会和其它读环境变量的测试并发
        unsafe { std::env::set_var("PIXMANAGER_DATA_DIR", &dir) };
        std::fs::write(
            dir.join(SETTINGS_FILE_NAME),
            r#"{"refresh_token":"legacy"}"#,
        )
        .expect("写旧配置");

        // 旧配置先迁移成 a1 并成为当前账号
        let list = list_accounts().expect("列出账号");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "a1");
        assert!(list[0].is_active);

        // 网页登录 / 保存新 token 走同一条 upsert：新增第二个账号并成为当前账号
        save_web_login("second-token", None, Some(42), Some("小号")).expect("新增账号");
        let accounts = list_accounts().expect("列出账号");
        assert_eq!(accounts.len(), 2);
        let added = accounts
            .iter()
            .find(|account| account.id == "a2")
            .expect("新账号 a2")
            .clone();
        assert_eq!(added.name, "小号");
        assert!(added.is_active, "新账号应成为当前账号");

        // 再登录同一账号（user_id 相同、token 已轮换）：更新而非重复新增
        save_web_login("second-token-rotated", None, Some(42), Some("小号改名"))
            .expect("更新账号");
        let accounts = list_accounts().expect("列出账号");
        assert_eq!(accounts.len(), 2, "同一 user_id 不应重复添加");
        let updated = accounts
            .iter()
            .find(|account| account.id == "a2")
            .expect("账号 a2");
        assert_eq!(updated.name, "小号改名");
        assert!(updated.is_active);

        // 切换后立即持久化，重新读文件仍然是新账号（模拟重启）
        switch_account("a1".to_string()).expect("切回旧账号");
        switch_account(added.id.clone()).expect("切换账号");
        let list = list_accounts().expect("列出账号");
        assert_eq!(
            list.iter().find(|account| account.is_active).map(|account| account.id.as_str()),
            Some("a2")
        );
        assert_eq!(
            read_file().expect("读配置").active_account_id.as_deref(),
            Some("a2")
        );

        // 重命名生效并落盘
        rename_account(added.id.clone(), "另一个名字".to_string()).expect("重命名");
        let list = list_accounts().expect("列出账号");
        assert_eq!(
            list.iter()
                .find(|account| account.id == "a2")
                .map(|account| account.name.as_str()),
            Some("另一个名字")
        );

        // 删除当前账号：自动切到剩余第一个
        remove_account(added.id.clone()).expect("删除当前账号");
        let list = list_accounts().expect("列出账号");
        assert_eq!(list.len(), 1);
        assert!(list[0].is_active);

        // 删除最后一个：报错，一个都不能留
        let error = remove_account(list[0].id.clone()).expect_err("最后一个账号不能删");
        assert_eq!(error.message, "至少保留一个账号");

        match previous {
            Some(value) => unsafe { std::env::set_var("PIXMANAGER_DATA_DIR", value) },
            None => unsafe { std::env::remove_var("PIXMANAGER_DATA_DIR") },
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_update_is_scoped_to_the_active_account_and_uid() {
        let mut file = SettingsFile::default();
        apply_web_login(&mut file, "first", Some("42_old"), Some(42), None).unwrap();
        let first = file.active_account_id.clone().unwrap();
        assert!(replace_web_session(&mut file, &first, 42, "43_wrong").is_err());
        assert_eq!(current_web_session(&file).as_deref(), Some("42_old"));
        replace_web_session(&mut file, &first, 42, "42_new").unwrap();
        assert_eq!(current_web_session(&file).as_deref(), Some("42_new"));
        assert_eq!(current_token(&file).as_deref(), Some("first"));
        apply_web_login(&mut file, "second", Some("43_other"), Some(43), None).unwrap();
        assert!(replace_web_session(&mut file, &first, 42, "42_late").is_err());
        assert_eq!(current_web_session(&file).as_deref(), Some("43_other"));
        assert_eq!(file.accounts.as_ref().unwrap()[0].web_session.as_deref(), Some("42_new"));
    }

    #[test]
    fn web_login_keeps_the_session_when_the_same_account_refreshes_its_token() {
        let mut file = SettingsFile::default();
        assert!(apply_web_login(&mut file, "token", Some("42_fixture"), Some(42), None).unwrap());
        assert!(apply_web_login(&mut file, "rotated", None, Some(42), None).unwrap());
        assert_eq!(current_web_session(&file).as_deref(), Some("42_fixture"));
        assert_eq!(current_token(&file).as_deref(), Some("rotated"));
        assert_eq!(account_views(&file).len(), 1);
        assert!(to_view(&file).has_web_session);
    }

    #[test]
    fn web_login_never_gives_a_new_account_the_previous_accounts_session() {
        let mut file = SettingsFile::default();
        assert!(apply_web_login(&mut file, "first", Some("42_fixture"), Some(42), None).unwrap());
        file.web_session = Some("42_legacy".into());
        assert!(!apply_web_login(&mut file, "second", Some("42_fixture"), Some(43), None).unwrap());
        assert_eq!(current_web_session(&file), None);
        assert!(!to_view(&file).has_web_session);
        let accounts = account_views(&file);
        assert!(accounts[0].has_web_session);
        assert!(accounts[1].is_active);
        assert!(!accounts[1].has_web_session);
        assert!(apply_web_login(&mut file, "second-rotated", Some("43_new"), Some(43), None).unwrap());
        assert_eq!(current_web_session(&file).as_deref(), Some("43_new"));
    }

    #[test]
    fn account_refresh_updates_the_original_account_after_switching() {
        let mut file = SettingsFile::default();
        apply_web_login(&mut file, "first", None, None, None).unwrap();
        apply_web_login(&mut file, "second", None, Some(22), None).unwrap();
        assert!(apply_account_refresh(&mut file, "first", Some("rotated"), Some(11)));
        assert!(!apply_account_refresh(&mut file, "first", None, Some(99)));
        assert_eq!(current_token(&file).as_deref(), Some("second"));
        let accounts = account_views(&file);
        assert_eq!(accounts[0].pixiv_user_id, Some(11));
        assert_eq!(accounts[1].pixiv_user_id, Some(22));
        assert!(accounts[1].is_active);
    }

    #[test]
    fn next_account_id_counts_from_largest_number() {
        let mut accounts = vec![
            AccountFile {
                id: "a2".to_string(),
                name: "账号 2".to_string(),
                refresh_token: "t".to_string(),
                web_session: None,
                protected_login: None,
                online_content_filters: OnlineContentFilters::default(),
                user_id: None,
            },
            AccountFile {
                id: "a7".to_string(),
                name: "账号 7".to_string(),
                refresh_token: "t".to_string(),
                web_session: None,
                protected_login: None,
                online_content_filters: OnlineContentFilters::default(),
                user_id: None,
            },
        ];
        assert_eq!(next_account_id(&accounts), "a8");
        let id = push_account(&mut accounts, "new".to_string(), None, None, Some(7));
        assert_eq!(id, "a8");
        assert_eq!(accounts.last().unwrap().name, "账号 8");
        assert_eq!(accounts.last().unwrap().refresh_token, "new");
        assert_eq!(accounts.last().unwrap().user_id, Some(7));
    }
}
