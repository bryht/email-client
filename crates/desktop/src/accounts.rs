//! 桌面账号清单只记录连接参数、缓存目录、每个账号的简称和颜色，以及“全部邮箱”中暂时隐藏的账号。
use crate::lang::tr;
use crate::settings::config_dir;
use mail_sync::account::AccountConfig;
use mail_sync::credentials::{SecretStore, forget_gmail, forget_outlook};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub account: AccountConfig,
    pub dir: PathBuf,
    #[serde(default)]
    pub signature: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// 用户起的简称，如“工作”“个人”；为空时按服务商或地址显示。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// `PALETTE` 中的序号；为空时自动分配。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<usize>,
}

/// 账号颜色：在浅色和深色界面上都看得清的中等亮度。Gmail 默认红色，Outlook 默认蓝色。
pub const PALETTE: [(&str, &str, &str); 8] = [
    ("#2f6fde", "蓝", "Blue"),
    ("#d9473f", "红", "Red"),
    ("#2e9e6a", "绿", "Green"),
    ("#e39b1a", "橙", "Orange"),
    ("#8a5cd6", "紫", "Purple"),
    ("#d95c9a", "粉", "Pink"),
    ("#1a9bb5", "青", "Teal"),
    ("#8b7355", "棕", "Brown"),
];

/// 界面上区分账号用的标记：颜色、简称和完整地址。
#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    /// 简称；没有起名时为服务商（同一服务商有多个账号时为地址）。
    pub name: String,
    /// 完整地址；同一地址同时连接了 Gmail 和 Outlook 时附上服务商。
    pub address: String,
    pub color: &'static str,
}

impl Mark {
    /// 只有一个邮箱时不需要区分，返回空列表。
    pub fn for_profiles(profiles: &[Profile]) -> Vec<Mark> {
        if profiles.len() < 2 {
            return Vec::new();
        }
        let colors = color_indexes(profiles);
        profiles
            .iter()
            .zip(colors)
            .map(|(p, color)| Mark {
                name: p.short_name(profiles),
                address: p.label(profiles),
                color: PALETTE[color].0,
            })
            .collect()
    }
}

/// 每个账号的颜色序号：先保留用户选的颜色，其余账号按服务商的默认色分配，
/// 已被占用时依次取下一个没用过的颜色；八种都用完后再循环。
pub fn color_indexes(profiles: &[Profile]) -> Vec<usize> {
    let mut used: Vec<usize> = profiles
        .iter()
        .filter_map(|p| p.color)
        .filter(|&c| c < PALETTE.len())
        .collect();
    profiles
        .iter()
        .map(|p| {
            if let Some(c) = p.color.filter(|&c| c < PALETTE.len()) {
                return c;
            }
            let preferred = match p.account {
                AccountConfig::Outlook { .. } => 0,
                AccountConfig::Gmail { .. } => 1,
            };
            let free = (0..PALETTE.len())
                .map(|step| (preferred + step) % PALETTE.len())
                .find(|c| !used.contains(c))
                .unwrap_or(used.len() % PALETTE.len());
            used.push(free);
            free
        })
        .collect()
}

impl Profile {
    pub fn own_addresses(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.account.address()).chain(self.aliases.iter().map(String::as_str))
    }

    pub fn set_aliases(&mut self, input: &str) -> Result<(), String> {
        use email_address::{EmailAddress, Options};
        let mut aliases = Vec::<String>::new();
        for address in input.lines().map(str::trim).filter(|s| !s.is_empty()) {
            EmailAddress::parse_with_options(address, Options::default().without_display_text())
                .map_err(|_| {
                    t!(
                        "别名地址无效：{address}",
                        "Invalid alias address: {address}"
                    )
                })?;
            if !address.eq_ignore_ascii_case(self.account.address())
                && !aliases.iter().any(|a| a.eq_ignore_ascii_case(address))
            {
                aliases.push(address.to_owned());
            }
        }
        self.aliases = aliases;
        Ok(())
    }

    pub fn provider(&self) -> &'static str {
        match self.account {
            AccountConfig::Gmail { .. } => "Gmail",
            AccountConfig::Outlook { .. } => "Outlook",
        }
    }

    /// 界面上显示的简称：用户起的名字；否则是服务商，同一服务商有多个账号时用地址。
    pub fn short_name(&self, profiles: &[Profile]) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            name.to_owned()
        } else if profiles
            .iter()
            .filter(|p| p.provider() == self.provider())
            .count()
            > 1
        {
            self.account.address().to_owned()
        } else {
            self.provider().to_owned()
        }
    }

    pub fn label(&self, profiles: &[Profile]) -> String {
        let address = self.account.address();
        if profiles.iter().any(|p| {
            p.account.address().eq_ignore_ascii_case(address) && p.provider() != self.provider()
        }) {
            format!("{address}（{}）", self.provider())
        } else {
            address.to_owned()
        }
    }

    pub fn key(&self) -> String {
        let kind = self.provider().to_ascii_lowercase();
        format!("{kind}-{}", self.account.address().to_lowercase())
    }

    /// 缓存目录在默认位置（各账号独立的子目录）时才允许由程序删除；用户自己指定的目录
    /// 可能还有其他文件，不删。
    pub fn has_default_dir(&self) -> bool {
        mailboxes_root().is_some_and(|root| is_inside(&self.dir, &root))
    }

    /// 删除此账号保存在系统凭据管理器中的登录凭据，只涉及本账号的服务商。
    pub fn forget_credentials(&self, store: &dyn SecretStore) -> Result<(), String> {
        let address = self.account.address();
        match self.account {
            AccountConfig::Gmail { .. } => forget_gmail(store, address),
            AccountConfig::Outlook { .. } => forget_outlook(store, address),
        }
        .map_err(|e| e.to_string())
    }

    /// 断开账号：先删除登录凭据，再按需删除下载到本机的邮件，最后从账号清单中移除。
    /// 每一步都可重复执行；任何一步失败都会停下，账号仍留在清单中，可以再试一次。
    /// 最容易失败的凭据管理器放在最前面，它不可用时不会白白删掉本地邮件。
    pub fn disconnect(
        &self,
        store: &dyn SecretStore,
        delete_mail: bool,
    ) -> Result<Accounts, String> {
        self.disconnect_at(
            &Accounts::path()?,
            mailboxes_root().as_deref(),
            store,
            delete_mail,
        )
    }

    fn disconnect_at(
        &self,
        list: &Path,
        root: Option<&Path>,
        store: &dyn SecretStore,
        delete_mail: bool,
    ) -> Result<Accounts, String> {
        self.forget_credentials(store)?;
        if delete_mail && root.is_some_and(|root| is_inside(&self.dir, root)) {
            match std::fs::remove_dir_all(&self.dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    let dir = self.dir.display();
                    return Err(t!("无法删除 {dir}：{e}", "Could not delete {dir}: {e}"));
                }
            }
        }
        Accounts::remove_at(list, &self.key())
    }

    pub fn form(
        outlook: bool,
        address: &str,
        client_id: &str,
        directory: &str,
    ) -> Result<Self, String> {
        let address = address.trim();
        let (local, domain) = address
            .split_once('@')
            .ok_or(tr("请填写完整邮箱地址", "Enter a full email address"))?;
        if local.is_empty()
            || domain.is_empty()
            || domain.contains('@')
            || address.chars().any(char::is_whitespace)
            || address.chars().any(char::is_control)
        {
            return Err(tr("请输入有效的邮箱地址", "Enter a valid email address").into());
        }
        let account = if outlook {
            let client_id = client_id.trim();
            if client_id.is_empty() {
                return Err(tr(
                    "请填写微软应用的客户端 ID",
                    "Enter the Microsoft application (client) ID",
                )
                .into());
            }
            AccountConfig::Outlook {
                aliases: Vec::new(),
                address: address.into(),
                client_id: client_id.into(),
                base: None,
                days: None,
            }
        } else {
            AccountConfig::Gmail {
                google_oauth: false,
                aliases: Vec::new(),
                address: address.into(),
                mock: None,
                days: None,
            }
        };
        let dir = if directory.trim().is_empty() {
            let key = address
                .to_lowercase()
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() {
                        char::from(b).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>();
            let provider = if outlook { "outlook" } else { "gmail" };
            mailboxes_root()
                .ok_or(tr(
                    "找不到本机数据目录，请填写缓存目录",
                    "Cannot find the local data folder. Enter a cache folder",
                ))?
                .join(format!("{provider}-{key}"))
        } else {
            let path = PathBuf::from(directory.trim());
            if !path.is_absolute() {
                return Err(tr(
                    "缓存目录需要使用绝对路径",
                    "The cache folder must be an absolute path",
                )
                .into());
            }
            path
        };
        Ok(Self {
            account,
            dir,
            signature: String::new(),
            aliases: Vec::new(),
            name: String::new(),
            color: None,
        })
    }
}

pub const ALL_MAILBOXES: &str = "all";

/// 各账号默认缓存目录的上一级（`%LOCALAPPDATA%\Parley\mailboxes`）。
fn mailboxes_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("Parley").join("mailboxes"))
}

/// `dir` 是 `root` 下面的目录（不含 `root` 本身，也不含 `..`）。
fn is_inside(dir: &Path, root: &Path) -> bool {
    dir.starts_with(root)
        && dir != root
        && !dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

#[derive(Default, Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Accounts {
    pub profiles: Vec<Profile>,
    /// 旧版本的视图设置：单个账号的标识或 `ALL_MAILBOXES`。新版本只在没有 `hidden` 时读取它，
    /// 写入时按 `hidden` 换算，降级到旧版本时大致保持同样的视图。
    pub active: Option<String>,
    /// 合并视图中暂时不显示的账号。这些账号照常在后台同步和通知新邮件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<Vec<String>>,
}

impl Accounts {
    fn path() -> Result<PathBuf, String> {
        Ok(config_dir()
            .ok_or(tr(
                "找不到系统配置目录",
                "Cannot find the system settings folder",
            ))?
            .join("accounts.json"))
    }

    pub fn load() -> Result<Self, String> {
        Self::read(&Self::path()?)
    }

    fn read(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                t!(
                    "读取账号清单失败：{e}",
                    "Could not read the account list: {e}"
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// 每个账号是否显示在邮件列表中，与 `profiles` 一一对应。至少显示一个账号。
    pub fn shown(&self) -> Vec<bool> {
        let hidden: Vec<String> = match (&self.hidden, self.active.as_deref()) {
            (Some(hidden), _) => hidden.clone(),
            // 旧版本只看一个账号时，其余账号算作隐藏。
            (None, Some(active))
                if active != ALL_MAILBOXES && self.profiles.iter().any(|p| p.key() == active) =>
            {
                self.profiles
                    .iter()
                    .map(Profile::key)
                    .filter(|k| k != active)
                    .collect()
            }
            _ => Vec::new(),
        };
        let shown: Vec<bool> = self
            .profiles
            .iter()
            .map(|p| !hidden.contains(&p.key()))
            .collect();
        if shown.iter().any(|&s| s) {
            shown
        } else {
            vec![true; self.profiles.len()]
        }
    }

    pub fn register(profile: &Profile) -> Result<Self, String> {
        Self::update(&Self::path()?, &profile.key(), Some(profile))
    }

    /// 保存邮件列表中显示哪些账号（与 `profiles` 一一对应）。
    pub fn show(shown: &[bool]) -> Result<Self, String> {
        Self::show_at(&Self::path()?, shown)
    }

    fn show_at(path: &Path, shown: &[bool]) -> Result<Self, String> {
        Self::edit(path, |all| {
            if shown.len() != all.profiles.len() {
                return Err(tr(
                    "账号清单已在别处更改，请重试",
                    "The account list changed elsewhere. Please try again",
                )
                .into());
            }
            all.hidden = Some(
                all.profiles
                    .iter()
                    .zip(shown)
                    .filter(|(_, shown)| !**shown)
                    .map(|(p, _)| p.key())
                    .collect(),
            );
            Ok(())
        })
    }

    /// 添加或重新连接账号。刚连接的账号总是显示出来。
    fn update(path: &Path, key: &str, profile: Option<&Profile>) -> Result<Self, String> {
        Self::edit(path, |all| {
            if let Some(profile) = profile {
                if let Some(old) = all.profiles.iter_mut().find(|p| p.key() == key) {
                    old.account = profile.account.clone();
                    old.dir.clone_from(&profile.dir);
                } else {
                    all.profiles.push(profile.clone())
                }
            } else if !all.profiles.iter().any(|p| p.key() == key) {
                return Err(tr(
                    "此账号已从账号清单移除，请重新连接",
                    "This account was removed from the account list. Please connect it again",
                )
                .into());
            }
            let shown = all.shown();
            all.hidden = Some(
                all.profiles
                    .iter()
                    .zip(shown)
                    .filter(|(p, shown)| !shown && p.key() != key)
                    .map(|(p, _)| p.key())
                    .collect(),
            );
            Ok(())
        })
    }

    /// 从清单中移除账号（由 `Profile::disconnect` 调用）。剩下的账号都被隐藏时全部显示。
    fn remove_at(path: &Path, key: &str) -> Result<Self, String> {
        Self::edit(path, |all| {
            let shown = all.shown();
            let hidden = all
                .profiles
                .iter()
                .zip(shown)
                .filter(|(p, shown)| !shown && p.key() != key)
                .map(|(p, _)| p.key())
                .collect();
            all.profiles.retain(|p| p.key() != key);
            all.hidden = Some(hidden);
            Ok(())
        })
    }

    /// 写入前整理：去掉已不存在的隐藏账号，并按显示的账号换算旧版本的 `active`。
    fn normalize(&mut self) {
        let shown = self.shown();
        let keys: Vec<String> = self.profiles.iter().map(Profile::key).collect();
        if let Some(hidden) = &mut self.hidden {
            hidden.retain(|k| keys.contains(k));
            if shown.iter().all(|&s| s) {
                hidden.clear();
            }
        }
        let visible: Vec<&String> = keys
            .iter()
            .zip(&shown)
            .filter(|(_, s)| **s)
            .map(|(k, _)| k)
            .collect();
        self.active = match visible.as_slice() {
            [] => None,
            [one] => Some((*one).clone()),
            _ => Some(ALL_MAILBOXES.to_owned()),
        };
    }

    pub fn edit_profile(
        key: &str,
        change: impl FnOnce(&mut Profile) -> Result<(), String>,
    ) -> Result<Self, String> {
        Self::edit(&Self::path()?, |all| {
            let profile = all.profiles.iter_mut().find(|p| p.key() == key).ok_or(tr(
                "此账号已从账号清单移除",
                "This account was removed from the account list",
            ))?;
            change(profile)
        })
    }

    /// 把位于 `from` 下面的缓存目录改为 `to` 下面的同一位置（数据目录整体改名后调用）。
    pub fn relocate(from: &Path, to: &Path) -> Result<(), String> {
        Self::relocate_at(&Self::path()?, from, to)
    }

    fn relocate_at(list: &Path, from: &Path, to: &Path) -> Result<(), String> {
        if !Self::read(list)?
            .profiles
            .iter()
            .any(|p| p.dir.starts_with(from))
        {
            return Ok(());
        }
        Self::edit(list, |all| {
            for profile in &mut all.profiles {
                if let Ok(rest) = profile.dir.strip_prefix(from) {
                    profile.dir = to.join(rest);
                }
            }
            Ok(())
        })
        .map(drop)
    }

    fn edit(
        path: &Path,
        change: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<Self, String> {
        let parent = path
            .parent()
            .ok_or(tr("账号清单目录无效", "The account list folder is invalid"))?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))
            .map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        let mut all = Self::read(path)?;
        change(&mut all)?;
        all.normalize();
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(&mut temp, &all).map_err(|e| e.to_string())?;
        temp.flush()
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        temp.persist(path).map_err(|e| e.to_string())?;
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_are_per_account_and_excluded_from_reply_all() {
        let mut p = Profile::form(false, "me@example.com", "", "").unwrap();
        p.set_aliases(" Work@example.com \r\nwork@example.com\nMe@example.com")
            .unwrap();
        assert_eq!(p.aliases, ["Work@example.com"]);
        assert!(p.set_aliases("other@example.com\ninvalid").is_err());
        let me: Vec<_> = p.own_addresses().map(str::to_owned).collect();
        let mail = mail_core::Email::parse(b"From: maya@example.com\r\nTo: work@example.com\r\nCc: me@example.com, bob@example.com\r\n\r\nHello").unwrap();
        let recipients = mail.reply_all_recipients(&me);
        assert_eq!(recipients.to[0].address, "maya@example.com");
        assert_eq!(recipients.cc.len(), 1);
        assert_eq!(recipients.cc[0].address, "bob@example.com");
        p.set_aliases("").unwrap();
        assert!(p.aliases.is_empty());
    }

    #[test]
    fn account_registry_keeps_both_profiles_names_and_colors() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("accounts.json");
        let first =
            Profile::form(false, "First@example.com", "", tmp.path().to_str().unwrap()).unwrap();
        let mut second = Profile::form(true, "second@example.com", "application-id", "").unwrap();
        Accounts::update(&path, &first.key(), Some(&first)).unwrap();
        Accounts::update(&path, &second.key(), Some(&second)).unwrap();
        Accounts::edit(&path, |all| {
            all.profiles[1].name = "Work".into();
            all.profiles[1].color = Some(4);
            Ok(())
        })
        .unwrap();
        // 重新连接只更新连接参数，保留简称和颜色。
        second.dir = tmp.path().join("changed");
        Accounts::update(&path, &second.key(), Some(&second)).unwrap();
        let restored = Accounts::read(&path).unwrap();
        second.name = "Work".into();
        second.color = Some(4);
        assert_eq!(restored.profiles, vec![first.clone(), second.clone()]);
        assert_eq!(restored.shown(), [true, true]);
        std::fs::write(&path, b"{").unwrap();
        assert!(Accounts::update(&path, &first.key(), None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
    }

    #[test]
    fn relocate_moves_only_dirs_under_the_old_root() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("accounts.json");
        let (old, new) = (tmp.path().join("Letterdesk"), tmp.path().join("Parley"));
        let custom = tmp.path().join("Documents/mail");
        let inside = old.join("mailboxes/gmail-a");
        for (address, dir) in [("a@example.com", &inside), ("b@example.com", &custom)] {
            let p = Profile::form(false, address, "", dir.to_str().unwrap()).unwrap();
            Accounts::update(&path, &p.key(), Some(&p)).unwrap();
        }
        Accounts::relocate_at(&path, &old, &new).unwrap();
        let dirs: Vec<PathBuf> = Accounts::read(&path)
            .unwrap()
            .profiles
            .into_iter()
            .map(|p| p.dir)
            .collect();
        assert_eq!(dirs, [new.join("mailboxes/gmail-a"), custom]);
        // 没有账号清单时不报错。
        Accounts::relocate_at(&tmp.path().join("none.json"), &old, &new).unwrap();
    }

    fn registry(addresses: &[&str]) -> (tempfile::TempDir, PathBuf, Vec<Profile>) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("accounts.json");
        let profiles: Vec<Profile> = addresses
            .iter()
            .map(|a| Profile::form(false, a, "", tmp.path().join(a).to_str().unwrap()).unwrap())
            .collect();
        for p in &profiles {
            Accounts::update(&path, &p.key(), Some(p)).unwrap();
        }
        (tmp, path, profiles)
    }

    #[test]
    fn hidden_accounts_are_saved_and_never_hide_everything() {
        let (_tmp, path, p) = registry(&["a@example.com", "b@example.com", "c@example.com"]);
        let all = Accounts::show_at(&path, &[false, true, false]).unwrap();
        assert_eq!(all.shown(), [false, true, false]);
        assert_eq!(all.active, Some(p[1].key()), "旧版本只看 b");
        assert_eq!(Accounts::read(&path).unwrap().shown(), [false, true, false]);
        let all = Accounts::show_at(&path, &[true, true, false]).unwrap();
        assert_eq!(all.active.as_deref(), Some(ALL_MAILBOXES));
        // 全部隐藏等于全部显示。
        let all = Accounts::show_at(&path, &[false, false, false]).unwrap();
        assert_eq!(all.shown(), [true, true, true]);
        assert_eq!(all.hidden, Some(Vec::new()));
        // 清单在别处变了：不按错位的序号保存。
        assert!(Accounts::show_at(&path, &[true, false]).is_err());
    }

    #[test]
    fn a_newly_connected_account_is_shown() {
        let (tmp, path, p) = registry(&["a@example.com", "b@example.com"]);
        Accounts::show_at(&path, &[false, true]).unwrap();
        let c = Profile::form(
            false,
            "c@example.com",
            "",
            tmp.path().join("c").to_str().unwrap(),
        )
        .unwrap();
        let all = Accounts::update(&path, &c.key(), Some(&c)).unwrap();
        assert_eq!(all.shown(), [false, true, true]);
        // 重新连接被隐藏的账号也会显示它。
        let all = Accounts::update(&path, &p[0].key(), Some(&p[0])).unwrap();
        assert_eq!(all.shown(), [true, true, true]);
    }

    #[test]
    fn the_view_saved_by_an_older_version_is_migrated() {
        let (_tmp, path, p) = registry(&["a@example.com", "b@example.com", "c@example.com"]);
        let mut old = Accounts::read(&path).unwrap();
        old.hidden = None;
        old.active = Some(p[1].key());
        assert_eq!(old.shown(), [false, true, false]);
        old.active = Some(ALL_MAILBOXES.into());
        assert_eq!(old.shown(), [true, true, true]);
        old.active = Some("gmail-gone@example.com".into());
        assert_eq!(old.shown(), [true, true, true]);
    }

    #[test]
    fn removing_an_account_keeps_the_others_hidden_or_shown() {
        let (_tmp, path, p) = registry(&["a@example.com", "b@example.com", "c@example.com"]);
        Accounts::show_at(&path, &[false, true, false]).unwrap();
        let all = Accounts::remove_at(&path, &p[2].key()).unwrap();
        assert_eq!(all.profiles, [p[0].clone(), p[1].clone()]);
        assert_eq!(all.shown(), [false, true]);
        assert_eq!(Accounts::read(&path).unwrap(), all);
        // 移除唯一显示的账号：剩下的账号全部显示。
        let all = Accounts::remove_at(&path, &p[1].key()).unwrap();
        assert_eq!(all.shown(), [true]);
        assert_eq!(all.active, Some(p[0].key()));
        let all = Accounts::remove_at(&path, &p[0].key()).unwrap();
        assert!(all.profiles.is_empty() && all.active.is_none());
        // 再移除一次不报错。
        assert_eq!(Accounts::remove_at(&path, &p[0].key()).unwrap(), all);
    }

    #[test]
    fn marks_use_provider_colors_names_and_avoid_clashes() {
        // 缓存目录必须是绝对路径；"/tmp/…" 在 Windows 上不是。
        let tmp = tempfile::tempdir().unwrap();
        let dir = |name: &str| tmp.path().join(name).to_str().unwrap().to_owned();
        let gmail = Profile::form(false, "me@gmail.com", "", &dir("g")).unwrap();
        let outlook = Profile::form(true, "me@outlook.com", "id", &dir("o")).unwrap();
        assert!(Mark::for_profiles(std::slice::from_ref(&gmail)).is_empty());
        let marks = Mark::for_profiles(&[gmail.clone(), outlook.clone()]);
        assert_eq!(marks[0].name, "Gmail");
        assert_eq!(marks[0].color, PALETTE[1].0);
        assert_eq!(marks[1].name, "Outlook");
        assert_eq!(marks[1].color, PALETTE[0].0);
        assert_eq!(marks[1].address, "me@outlook.com");
        // 两个 Gmail：用地址区分，颜色不同；用户选的颜色优先，自动分配的颜色让开。
        let mut second = Profile::form(false, "other@gmail.com", "", &dir("g2")).unwrap();
        second.color = Some(1);
        second.name = " Personal ".into();
        let profiles = [gmail, second, outlook];
        assert_eq!(color_indexes(&profiles), [2, 1, 0]);
        let marks = Mark::for_profiles(&profiles);
        assert_eq!(marks[0].name, "me@gmail.com");
        assert_eq!(marks[1].name, "Personal");
    }

    #[test]
    fn a_damaged_account_list_is_left_alone_when_removing() {
        let (_tmp, path, p) = registry(&["a@example.com"]);
        std::fs::write(&path, b"{").unwrap();
        assert!(Accounts::remove_at(&path, &p[0].key()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
    }

    #[test]
    fn a_credential_store_failure_leaves_the_account_and_its_mail_untouched() {
        use mail_sync::SyncError;
        struct Locked;
        impl SecretStore for Locked {
            fn get(&self, _: &str) -> Result<Option<String>, SyncError> {
                Err(SyncError::Credential("locked".into()))
            }
            fn set(&self, _: &str, _: &str) -> Result<(), SyncError> {
                Err(SyncError::Credential("locked".into()))
            }
            fn delete(&self, _: &str) -> Result<(), SyncError> {
                Err(SyncError::Credential("locked".into()))
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let list = tmp.path().join("accounts.json");
        let root = tmp.path().join("mailboxes");
        let dir = root.join("gmail-a");
        let a = Profile::form(false, "a@example.com", "", dir.to_str().unwrap()).unwrap();
        Accounts::update(&list, &a.key(), Some(&a)).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mail.eml"), b"x").unwrap();

        let error = a
            .disconnect_at(&list, Some(&root), &Locked, true)
            .unwrap_err();
        assert!(error.contains("locked"), "{error}");
        assert!(dir.join("mail.eml").exists(), "凭据没删掉时不删邮件");
        assert_eq!(Accounts::read(&list).unwrap().profiles, [a]);
    }

    #[test]
    fn disconnecting_forgets_credentials_and_only_deletes_mail_in_the_default_folder() {
        use mail_sync::credentials::{
            MemoryStore, load_gmail_password, load_outlook_tokens, save_gmail_password,
            save_outlook_tokens,
        };
        let tmp = tempfile::tempdir().unwrap();
        let list = tmp.path().join("config/accounts.json");
        let root = tmp.path().join("data/mailboxes");
        let custom = tmp.path().join("Documents/mail");
        let default = root.join("gmail-a%40example.com");
        let mut a = Profile::form(false, "a@example.com", "", default.to_str().unwrap()).unwrap();
        let b = Profile::form(false, "b@example.com", "", custom.to_str().unwrap()).unwrap();
        // 同一地址的 Outlook 账号凭据不受影响。
        let outlook = Profile::form(
            true,
            "a@example.com",
            "id",
            tmp.path().join("o").to_str().unwrap(),
        )
        .unwrap();
        for p in [&a, &b, &outlook] {
            Accounts::update(&list, &p.key(), Some(p)).unwrap();
            std::fs::create_dir_all(&p.dir).unwrap();
            std::fs::write(p.dir.join("mail.eml"), b"x").unwrap();
        }
        let store = MemoryStore::default();
        for address in ["a@example.com", "b@example.com"] {
            save_gmail_password(&store, address, "secret").unwrap();
        }
        let tokens = mail_sync::oauth::Tokens {
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: 1,
            scope: None,
        };
        save_outlook_tokens(&store, "a@example.com", &tokens).unwrap();

        // 不删邮件：缓存保留，凭据和清单条目都没了。
        let all = a.disconnect_at(&list, Some(&root), &store, false).unwrap();
        assert!(default.join("mail.eml").exists());
        assert_eq!(load_gmail_password(&store, "a@example.com").unwrap(), None);
        assert!(
            load_outlook_tokens(&store, "a@example.com")
                .unwrap()
                .is_some()
        );
        assert!(all.profiles.iter().all(|p| p.key() != a.key()));
        assert_eq!(all.profiles.len(), 2);

        // 删邮件：默认位置里的目录被删除；重复断开不报错。
        a.disconnect_at(&list, Some(&root), &store, true).unwrap();
        assert!(!default.exists());
        // 用户自己指定的目录即使勾选了也保留。
        b.disconnect_at(&list, Some(&root), &store, true).unwrap();
        assert!(custom.join("mail.eml").exists());
        assert_eq!(load_gmail_password(&store, "b@example.com").unwrap(), None);
        // 默认位置的判断：必须在根目录之内，不能是根目录本身，也不能借 `..` 跳出。
        a.dir = root.clone();
        assert!(!is_inside(&a.dir, &root));
        assert!(!is_inside(&root.join("../elsewhere"), &root));
        assert!(!is_inside(&custom, &root));
        assert!(is_inside(&default, &root));
    }
}
