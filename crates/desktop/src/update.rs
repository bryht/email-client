//! 自动更新（Windows 安装版）。
//!
//! 启动 1 分钟后及之后每小时查询 GitHub 上最新的正式 Release（草稿和预发布不算），托盘菜单的
//! “检查更新”可以立即检查。有更高版本时下载安装包，用同一 Release 中的 `SHA256SUMS.txt` 核对后
//! 放进 `%LOCALAPPDATA%\Letterdesk\updates`，然后通知界面：窗口左下角和托盘菜单出现“重启并更新”。
//! 下载好的更新在以下时机安装：
//!
//! - 用户点“重启并更新”：显示安装进度，装完重新打开窗口；
//! - 窗口关在托盘中（没有在用）超过 2 分钟：静默安装，装完在托盘中重新运行；
//! - 从托盘菜单退出：静默安装，不重新打开；
//! - 下次启动（包括开机自启）：先安装再启动新版本。
//!
//! 写信框和新邮件的草稿每次编辑都会保存，所以在托盘中自动重启不会丢失正在写的内容。
//!
//! 联网使用系统的证书库（企业网络、杀毒软件的 HTTPS 检查常装有自己的根证书），并在没有设置
//! `HTTPS_PROXY` 等环境变量时使用 Windows 的系统代理（“设置 → 网络 → 代理”中的手动代理）。
//!
//! 安装包以 `/LDUPDATE` 运行，先等 Letterdesk 退出（见 packaging/windows/letterdesk.iss），
//! 用 `/LDRELAUNCH` 指定装完（或安装失败）后重新打开的程序。每个下载好的安装包只自动尝试一次：
//! 启动前留下标记，再次启动时仍是旧版本就删掉它，等下一次检查重新下载。
//!
//! 只在安装版中启用（开发时直接运行的程序不检查）；托盘菜单可以关闭“自动更新”。

use crate::lang::tr;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// GitHub 仓库 ID 在改名后保持不变。
const RELEASE_API_URL: &str = "https://api.github.com/repositories/1474200493/releases/latest";
/// 改名前后，安装包和校验文件都必须来自本仓库的 Release。
const DOWNLOAD_PREFIXES: [&str; 2] = [
    "https://github.com/bryht/email-client/releases/download/",
    "https://github.com/bryht/parley/releases/download/",
];
const INSTALLER_PREFIX: &str = "Parley-";
const LEGACY_INSTALLER_PREFIX: &str = "Letterdesk-";
const INSTALLER_SUFFIX: &str = "-x64-setup.exe";
const SUMS: &str = "SHA256SUMS.txt";
/// 启动后多久第一次检查，之后每隔多久检查一次。
const FIRST_CHECK: Duration = Duration::from_secs(60);
const INTERVAL: Duration = Duration::from_secs(60 * 60);
/// 窗口在托盘中隐藏多久后自动安装下载好的更新。
pub const IDLE_BEFORE_INSTALL: Duration = Duration::from_secs(2 * 60);
/// 安装包大小上限，防止异常响应占满磁盘。
const MAX_INSTALLER: u64 = 300 * 1024 * 1024;
/// 安装包启动前留下的标记的扩展名。
const TRIED: &str = "tried";

/// 已下载并核对过的更新。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub version: Version,
    pub installer: PathBuf,
}

/// 怎样运行安装包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// 用户点了“重启并更新”：显示安装进度，装完打开窗口。
    Restart,
    /// 启动时发现已下载的更新：装完按原来的方式启动（`hidden` 为开机自启，只在托盘中运行）。
    Startup { hidden: bool },
    /// 窗口关在托盘中时自动安装：静默安装，装完在托盘中重新运行。
    Background,
    /// 从托盘退出：静默安装，不重新打开。
    Quit,
}

pub fn current() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo 版本号符合 semver")
}

/// 本程序是否检查更新：Windows 安装版，且没有在托盘菜单中关闭。
pub fn enabled() -> bool {
    available() && !crate::settings::Settings::load().no_auto_update
}

/// 本程序能否自动更新（不论是否关闭）：托盘菜单据此决定是否显示“自动更新”。
pub fn available() -> bool {
    cfg!(windows) && crate::platform::WEBVIEW && crate::identity::installed()
}

/// 下载的安装包放在这里（卸载时选择删除本地数据会一并删除）。
fn dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("Letterdesk").join("updates"))
}

fn installer_name(prefix: &str, version: &Version) -> String {
    format!("{prefix}{version}{INSTALLER_SUFFIX}")
}

fn installer_version(name: &str) -> Option<Version> {
    let version = name
        .strip_prefix(INSTALLER_PREFIX)
        .or_else(|| name.strip_prefix(LEGACY_INSTALLER_PREFIX))?
        .strip_suffix(INSTALLER_SUFFIX)?;
    Version::parse(version).ok()
}

fn marker(installer: &Path) -> PathBuf {
    installer.with_extension(TRIED)
}

// ---------- 与界面之间的通道 ----------

/// 一次检查的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ready(Ready),
    UpToDate,
    Failed(String),
}

/// 发给界面的检查结果；`manual` 为托盘菜单“检查更新”触发，界面据此告诉用户结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub outcome: Outcome,
    pub manual: bool,
}

type Channel = (
    UnboundedSender<Checked>,
    Mutex<Option<UnboundedReceiver<Checked>>>,
);

fn channel() -> &'static Channel {
    static CHANNEL: OnceLock<Channel> = OnceLock::new();
    CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

/// 只能取一次：界面根组件每收到一个值，说明完成了一次检查。
pub fn take_receiver() -> Option<UnboundedReceiver<Checked>> {
    channel().1.lock().ok()?.take()
}

/// 最近一次下载好的更新，退出时据此安装。
fn latest() -> &'static Mutex<Option<Ready>> {
    static LATEST: Mutex<Option<Ready>> = Mutex::new(None);
    &LATEST
}

// ---------- 启动和退出时安装 ----------

/// 启动时调用：有比当前版本新、还没尝试过的安装包就返回它。顺带清理旧的安装包和标记。
pub fn ready_at_startup() -> Option<Ready> {
    if !enabled() {
        return None;
    }
    scan(&dir()?, &current())
}

fn scan(dir: &Path, current: &Version) -> Option<Ready> {
    let mut best: Option<Ready> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(version) = installer_version(&name) else {
            // 中断的下载、旧标记等：没有对应安装包的都删掉。
            if path.extension().is_some_and(|x| x == "part")
                || (path.extension().is_some_and(|x| x == TRIED)
                    && !path.with_extension("exe").exists())
            {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        };
        let tried = marker(&path);
        if version <= *current || tried.exists() {
            // 已经装上，或上次尝试后仍是旧版本：删掉，等下一次检查重新下载。
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&tried);
            continue;
        }
        if best.as_ref().is_none_or(|b| version > b.version) {
            best = Some(Ready {
                version,
                installer: path,
            });
        }
    }
    best
}

/// 运行安装包（不等待）。调用方随后应退出程序，安装包会等它退出再安装。
pub fn launch(ready: &Ready, how: How) -> Result<(), String> {
    std::fs::write(marker(&ready.installer), ready.version.to_string()).map_err(|e| {
        t!(
            "无法写入更新标记：{e}",
            "Cannot write the update marker: {e}"
        )
    })?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let log = ready.installer.with_extension("log");
    std::process::Command::new(&ready.installer)
        .args(installer_args(how, &exe, &log))
        .spawn()
        .map(drop)
        .map_err(|e| t!("无法启动安装程序：{e}", "Cannot start the installer: {e}"))
}

fn installer_args(how: How, exe: &Path, log: &Path) -> Vec<String> {
    let quiet = match how {
        How::Restart | How::Startup { hidden: false } => "/SILENT",
        How::Startup { hidden: true } | How::Background | How::Quit => "/VERYSILENT",
    };
    let mut args: Vec<String> = [
        quiet,
        "/SP-",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/LDUPDATE",
    ]
    .map(String::from)
    .into();
    args.push(format!("/LOG={}", log.display()));
    if how != How::Quit {
        args.push(format!("/LDRELAUNCH={}", exe.display()));
    }
    if matches!(how, How::Startup { hidden: true } | How::Background) {
        args.push("/LDHIDDEN".into());
    }
    args
}

/// 运行安装程序，然后退出（“重启并更新”，或窗口在托盘中时自动安装）。
pub fn restart_now(ready: &Ready, how: How) -> Result<(), String> {
    launch(ready, how).map_err(|e| {
        t!(
            "无法安装更新 {}：{e}",
            "Cannot install update {}: {e}",
            ready.version
        )
    })?;
    crate::platform::quit();
    Ok(())
}

/// 从托盘退出时调用：有下载好的更新就静默安装。
#[cfg_attr(not(all(windows, feature = "webview")), allow(dead_code))]
pub fn install_on_quit() {
    let pending = latest().lock().ok().and_then(|l| l.clone());
    if let Some(ready) = pending.filter(|_| enabled())
        && let Err(e) = launch(&ready, How::Quit)
    {
        eprintln!(
            "{}",
            t!(
                "退出时安装更新失败：{e}",
                "Installing the update on quit failed: {e}"
            )
        );
    }
}

// ---------- 后台检查和下载 ----------

/// “检查更新”：唤醒后台线程立即检查（不论是否关闭了自动更新）。
#[cfg_attr(not(all(windows, feature = "webview")), allow(dead_code))]
pub fn check_now() {
    if let Some(wake) = wake().lock().ok().and_then(|w| w.clone()) {
        let _ = wake.send(());
    }
}

fn wake() -> &'static Mutex<Option<std::sync::mpsc::Sender<()>>> {
    static WAKE: Mutex<Option<std::sync::mpsc::Sender<()>>> = Mutex::new(None);
    &WAKE
}

/// 启动后台检查。不能自动更新的程序（开发版、非 Windows）什么也不做。
pub fn start() {
    if !available() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    if let Ok(mut wake) = wake().lock() {
        *wake = Some(tx);
    }
    std::thread::spawn(move || {
        let mut wait = FIRST_CHECK;
        loop {
            let manual = match rx.recv_timeout(wait) {
                Ok(()) => true,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            };
            wait = INTERVAL;
            if !manual && !enabled() {
                continue;
            }
            let outcome = match dir().ok_or_else(|| {
                tr("找不到本地数据目录", "Cannot find the local data folder").to_owned()
            }) {
                Ok(dir) => match check(&dir, &current()) {
                    Ok(Some(ready)) => {
                        if let Ok(mut latest) = latest().lock() {
                            *latest = Some(ready.clone());
                        }
                        Outcome::Ready(ready)
                    }
                    Ok(None) => Outcome::UpToDate,
                    Err(e) => Outcome::Failed(e),
                },
                Err(e) => Outcome::Failed(e),
            };
            if let Outcome::Failed(e) = &outcome {
                eprintln!(
                    "{}",
                    t!("检查更新失败：{e}", "Could not check for updates: {e}")
                );
            }
            let _ = channel().0.unbounded_send(Checked { outcome, manual });
        }
    });
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// 值得下载的新版本：安装包和校验和文件。
#[derive(Debug)]
struct Offer {
    version: Version,
    installer: Asset,
    sums: Asset,
}

fn offer(release: &Release, current: &Version) -> Result<Option<Offer>, String> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = release.tag_name.trim_start_matches('v');
    let version = Version::parse(tag).map_err(|e| {
        t!(
            "无法识别版本号 {}：{e}",
            "Unrecognized version {}: {e}",
            release.tag_name
        )
    })?;
    if version <= *current || !version.pre.is_empty() {
        return Ok(None);
    }
    let find = |name: &str| release.assets.iter().find(|a| a.name == name);
    let checked_asset = |asset: Option<&Asset>, name: &str| {
        let asset =
            asset.ok_or_else(|| t!("{} 中没有 {name}", "{} has no {name}", release.tag_name))?;
        if !DOWNLOAD_PREFIXES
            .iter()
            .any(|&prefix| asset.browser_download_url.starts_with(prefix))
        {
            let name = &asset.name;
            return Err(t!(
                "{name} 的下载地址不在本仓库：{}",
                "The download address for {name} is outside this repository: {}",
                asset.browser_download_url
            ));
        }
        Ok(asset.clone())
    };
    let name = installer_name(INSTALLER_PREFIX, &version);
    let installer = checked_asset(
        find(&name).or_else(|| find(&installer_name(LEGACY_INSTALLER_PREFIX, &version))),
        &name,
    )?;
    if installer.size > MAX_INSTALLER {
        return Err(t!(
            "安装包过大：{} 字节",
            "The installer is too large: {} bytes",
            installer.size
        ));
    }
    Ok(Some(Offer {
        sums: checked_asset(find(SUMS), SUMS)?,
        installer,
        version,
    }))
}

/// 从 `SHA256SUMS.txt`（`<十六进制>  <文件名>` 每行一个）中找出某个文件的校验和。
fn expected_sha256(sums: &str, name: &str) -> Option<[u8; 32]> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start();
        let file = file.strip_prefix('*').unwrap_or(file);
        (file == name).then(|| decode_hex(hash)).flatten()
    })
}

fn decode_hex(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

fn agent() -> ureq::Agent {
    let mut config = ureq::Agent::config_builder()
        // 系统证书库：企业网络、杀毒软件的 HTTPS 检查装有自己的根证书。
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
    if ureq::Proxy::try_from_env().is_none()
        && let Some(proxy) = system_proxy().and_then(|p| ureq::Proxy::new(&p).ok())
    {
        config = config.proxy(Some(proxy));
    }
    config
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(10 * 60)))
        .user_agent(format!("Letterdesk/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Windows 的系统代理（“设置 → 网络 → 代理”中的手动代理，即 Internet 选项中的代理服务器）。
/// 不支持自动配置脚本（PAC）。
#[cfg(windows)]
fn system_proxy() -> Option<String> {
    let key = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    if key.get_u32("ProxyEnable").ok()? == 0 {
        return None;
    }
    parse_proxy_server(&key.get_string("ProxyServer").ok()?)
}

#[cfg(not(windows))]
fn system_proxy() -> Option<String> {
    None
}

/// `ProxyServer` 可以是 `主机:端口`，也可以按协议分开写：`http=主机:端口;https=主机:端口;socks=…`。
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_proxy_server(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if !value.contains('=') {
        return Some(with_scheme(value, "http"));
    }
    let entries: Vec<(&str, &str)> = value
        .split(';')
        .filter_map(|e| e.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let pick = |name: &str| entries.iter().find(|(k, _)| k.eq_ignore_ascii_case(name));
    if let Some((_, v)) = pick("https").or_else(|| pick("http")) {
        return Some(with_scheme(v, "http"));
    }
    pick("socks").map(|(_, v)| with_scheme(v, "socks5"))
}

fn with_scheme(address: &str, scheme: &str) -> String {
    if address.contains("://") {
        address.to_owned()
    } else {
        format!("{scheme}://{address}")
    }
}

/// 查询最新 Release；有新版本时下载并核对，返回下载好的安装包。已下载过的不再下载。
fn check(dir: &Path, current: &Version) -> Result<Option<Ready>, String> {
    let agent = agent();
    let release: Release = match agent
        .get(RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => response.into_body().read_json().map_err(|e| {
            t!(
                "无法读取 Release 信息：{e}",
                "Cannot read the release information: {e}"
            )
        })?,
        // 还没有正式 Release。
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => {
            return Err(t!(
                "无法查询最新版本：{e}",
                "Cannot look up the latest version: {e}"
            ));
        }
    };
    let Some(offer) = offer(&release, current)? else {
        return Ok(None);
    };
    std::fs::create_dir_all(dir)
        .map_err(|e| t!("无法创建 {}：{e}", "Cannot create {}: {e}", dir.display()))?;
    let path = dir.join(&offer.installer.name);
    let ready = Ready {
        version: offer.version.clone(),
        installer: path.clone(),
    };
    if path.is_file() && !marker(&path).exists() {
        return Ok(Some(ready));
    }
    let sums = agent
        .get(&offer.sums.browser_download_url)
        .call()
        .and_then(|r| {
            r.into_body()
                .into_with_config()
                .limit(64 * 1024)
                .read_to_string()
        })
        .map_err(|e| t!("无法下载 {SUMS}：{e}", "Cannot download {SUMS}: {e}"))?;
    let expected = expected_sha256(&sums, &offer.installer.name).ok_or_else(|| {
        t!(
            "{SUMS} 中没有 {} 的校验和",
            "{SUMS} has no checksum for {}",
            offer.installer.name
        )
    })?;
    let body = agent
        .get(&offer.installer.browser_download_url)
        .call()
        .map_err(|e| t!("无法下载安装包：{e}", "Cannot download the installer: {e}"))?
        .into_body()
        .into_with_config()
        .limit(MAX_INSTALLER)
        .reader();
    let part = path.with_extension("part");
    let result = save_verified(body, &part, &expected).and_then(|()| {
        let _ = std::fs::remove_file(marker(&path));
        std::fs::rename(&part, &path)
            .map_err(|e| t!("无法保存安装包：{e}", "Cannot save the installer: {e}"))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result?;
    remove_others(dir, &path);
    Ok(Some(ready))
}

/// 只保留刚下载的安装包。
fn remove_others(dir: &Path, keep: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path != keep && installer_version(&name).is_some() {
            let _ = std::fs::remove_file(marker(&path));
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// 边写入边计算 SHA-256，与预期不符时报错。
fn save_verified(mut body: impl Read, path: &Path, expected: &[u8; 32]) -> Result<(), String> {
    let mut file = std::fs::File::create(path)
        .map_err(|e| t!("无法写入安装包：{e}", "Cannot write the installer: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = body.read(&mut buf).map_err(|e| {
            t!(
                "下载安装包中断：{e}",
                "The installer download was interrupted: {e}"
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| t!("无法写入安装包：{e}", "Cannot write the installer: {e}"))?;
    }
    file.sync_all()
        .map_err(|e| t!("无法写入安装包：{e}", "Cannot write the installer: {e}"))?;
    if hasher.finalize().as_slice() != expected {
        return Err(tr(
            "安装包的 SHA-256 与 SHA256SUMS.txt 不符",
            "The installer's SHA-256 does not match SHA256SUMS.txt",
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            browser_download_url: format!(
                "https://github.com/bryht/email-client/releases/download/v0.2.0/{name}"
            ),
            size: 10,
        }
    }

    fn release(tag: &str, assets: Vec<Asset>) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets,
        }
    }

    #[test]
    fn offers_only_newer_stable_releases_with_installer_and_checksums() {
        let assets = vec![asset("Letterdesk-0.2.0-x64-setup.exe"), asset(SUMS)];
        let r = release("v0.2.0", assets.clone());
        let o = offer(&r, &v("0.1.0")).unwrap().unwrap();
        assert_eq!(o.version, v("0.2.0"));
        assert_eq!(o.installer.name, "Letterdesk-0.2.0-x64-setup.exe");
        assert_eq!(o.sums.name, SUMS);
        // 同一版本或更旧的版本不更新。
        assert!(offer(&r, &v("0.2.0")).unwrap().is_none());
        assert!(offer(&r, &v("0.3.0")).unwrap().is_none());
        // 草稿、预发布不更新。
        let mut draft = release("v0.2.0", assets.clone());
        draft.draft = true;
        assert!(offer(&draft, &v("0.1.0")).unwrap().is_none());
        let pre = release(
            "v0.3.0-beta.1",
            vec![asset("Letterdesk-0.3.0-beta.1-x64-setup.exe"), asset(SUMS)],
        );
        assert!(offer(&pre, &v("0.1.0")).unwrap().is_none());
        // 缺少文件或下载地址不在本仓库时报错。
        assert!(offer(&release("v0.2.0", vec![asset(SUMS)]), &v("0.1.0")).is_err());
        let mut foreign = assets;
        foreign[0].browser_download_url = "https://example.com/setup.exe".into();
        assert!(offer(&release("v0.2.0", foreign), &v("0.1.0")).is_err());
    }

    #[test]
    fn offers_releases_after_the_repository_rename() {
        let mut assets = vec![asset("Letterdesk-0.2.0-x64-setup.exe"), asset(SUMS)];
        for asset in &mut assets {
            asset.browser_download_url = format!(
                "https://github.com/bryht/parley/releases/download/v0.2.0/{}",
                asset.name
            );
        }
        let r = release("v0.2.0", assets);
        assert!(offer(&r, &v("0.1.0")).unwrap().is_some());
    }

    #[test]
    fn prefers_parley_when_both_installer_names_are_published() {
        let r = release(
            "v0.2.0",
            vec![
                asset("Letterdesk-0.2.0-x64-setup.exe"),
                asset("Parley-0.2.0-x64-setup.exe"),
                asset(SUMS),
            ],
        );
        let o = offer(&r, &v("0.1.0")).unwrap().unwrap();
        assert_eq!(o.installer.name, "Parley-0.2.0-x64-setup.exe");
    }

    #[test]
    fn reads_checksums_written_by_the_release_workflow() {
        let hash = "ab".repeat(32);
        let sums = format!(
            "{hash}  Parley-0.2.0-x64-setup.exe\r\n{hash}  Letterdesk-0.2.0-x64-setup.exe\r\n"
        );
        for name in [
            "Parley-0.2.0-x64-setup.exe",
            "Letterdesk-0.2.0-x64-setup.exe",
        ] {
            assert_eq!(expected_sha256(&sums, name), Some([0xab; 32]));
        }
        assert_eq!(expected_sha256(&sums, "other.exe"), None);
        assert_eq!(
            expected_sha256(&format!("{hash} *a.exe"), "a.exe"),
            Some([0xab; 32])
        );
        assert_eq!(expected_sha256("zz  a.exe", "a.exe"), None);
    }

    #[test]
    fn saves_only_matching_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.part");
        let data = b"installer bytes";
        let good: [u8; 32] = Sha256::digest(data).into();
        assert!(save_verified(&data[..], &path, &good).is_ok());
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert!(save_verified(&data[..], &path, &[0; 32]).is_err());
    }

    #[test]
    fn startup_picks_the_newest_untried_installer_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let touch = |name: &str| std::fs::write(dir.path().join(name), b"x").unwrap();
        touch("Letterdesk-0.1.0-x64-setup.exe"); // 当前版本：删除
        touch("Letterdesk-0.2.0-x64-setup.exe");
        touch("Parley-0.3.0-x64-setup.exe");
        touch("Letterdesk-0.4.0-x64-setup.exe"); // 已尝试过：删除
        touch("Letterdesk-0.4.0-x64-setup.tried");
        touch("Letterdesk-0.5.0-x64-setup.part"); // 中断的下载：删除
        touch("Letterdesk-0.6.0-x64-setup.tried"); // 没有安装包的标记：删除
        let ready = scan(dir.path(), &v("0.1.0")).unwrap();
        assert_eq!(ready.version, v("0.3.0"));
        assert_eq!(
            ready.installer,
            dir.path().join("Parley-0.3.0-x64-setup.exe")
        );
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "Letterdesk-0.2.0-x64-setup.exe",
                "Parley-0.3.0-x64-setup.exe"
            ]
        );
        // 下载 0.3.0 后只保留它；装上之后也删掉。
        remove_others(dir.path(), &ready.installer);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(scan(dir.path(), &v("0.3.0")).is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn reads_the_windows_proxy_setting() {
        let p = |s: &str| parse_proxy_server(s);
        assert_eq!(
            p("127.0.0.1:7890").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            p("http=127.0.0.1:7890;https=127.0.0.1:7891;socks=127.0.0.1:7892").as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(p("http=proxy:80").as_deref(), Some("http://proxy:80"));
        assert_eq!(
            p("socks=127.0.0.1:1080").as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
        assert_eq!(p("  ").as_deref(), None);
    }

    #[test]
    fn installer_arguments_match_the_setup_script() {
        let exe = Path::new(r"C:\Users\a b\Letterdesk\letterdesk-desktop.exe");
        let log = Path::new(r"C:\tmp\setup.log");
        let args = installer_args(How::Restart, exe, log);
        assert_eq!(args[0], "/SILENT");
        assert!(args.contains(&"/LDUPDATE".to_owned()));
        assert!(args.contains(&format!("/LDRELAUNCH={}", exe.display())));
        assert!(!args.contains(&"/LDHIDDEN".to_owned()));
        let args = installer_args(How::Startup { hidden: true }, exe, log);
        assert_eq!(args[0], "/VERYSILENT");
        assert!(args.contains(&"/LDHIDDEN".to_owned()));
        let args = installer_args(How::Background, exe, log);
        assert_eq!(args[0], "/VERYSILENT");
        assert!(args.contains(&"/LDHIDDEN".to_owned()));
        assert!(args.contains(&format!("/LDRELAUNCH={}", exe.display())));
        let args = installer_args(How::Quit, exe, log);
        assert_eq!(args[0], "/VERYSILENT");
        assert!(!args.iter().any(|a| a.starts_with("/LDRELAUNCH")));
    }
}

#[cfg(test)]
mod live {
    /// 对真实的 GitHub Release 走一遍查询、下载和核对。需要网络，手动运行：
    /// `cargo test -p letterdesk-desktop update::live -- --ignored`
    #[test]
    #[ignore]
    fn downloads_the_latest_release() {
        let dir = tempfile::tempdir().unwrap();
        let ready = super::check(dir.path(), &semver::Version::new(0, 1, 0))
            .unwrap()
            .expect("应有比 0.1.0 新的版本");
        eprintln!("{ready:?}");
        assert!(ready.installer.is_file());
    }
}
