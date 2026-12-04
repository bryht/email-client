//! 桌面账号清单只记录连接参数、缓存目录及上次打开的账号。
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
        })
    }
}

pub const ALL_MAILBOXES: &str = "all";

/// 各账号默认缓存目录的上一级（`%LOCALAPPDATA%\Letterdesk\mailboxes`）。
fn mailboxes_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("Letterdesk").join("mailboxes"))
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
    pub active: Option<String>,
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

    pub fn current(&self) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| self.active.as_ref() == Some(&p.key()))
    }

    pub fn selected_profiles(&self) -> Vec<Profile> {
        if self.active.as_deref() == Some(ALL_MAILBOXES) {
            self.profiles.clone()
        } else {
            self.current().cloned().into_iter().collect()
        }
    }

    pub fn register(profile: &Profile) -> Result<Self, String> {
        Self::update(&Self::path()?, &profile.key(), Some(profile))
    }

    pub fn activate(key: &str) -> Result<Self, String> {
        Self::update(&Self::path()?, key, None)
    }

    fn update(path: &Path, key: &str, profile: Option<&Profile>) -> Result<Self, String> {
        Self::edit(path, |all| {
            if let Some(profile) = profile {
                if let Some(old) = all.profiles.iter_mut().find(|p| p.key() == key) {
                    old.account = profile.account.clone();
                    old.dir.clone_from(&profile.dir);
                } else {
                    all.profiles.push(profile.clone())
                }
            } else if !(all.profiles.iter().any(|p| p.key() == key)
                || key == ALL_MAILBOXES && all.profiles.len() >= 2)
            {
                return Err(tr(
                    "此账号已从账号清单移除，请重新连接",
                    "This account was removed from the account list. Please connect it again",
                )
                .into());
            }
            all.active = Some(key.to_owned());
            Ok(())
        })
    }

    /// 从清单中移除账号（由 `Profile::disconnect` 调用）。正在使用的账号被移除后改为清单中的
    /// 第一个账号；“全部邮箱”视图在剩下不到两个账号时同样如此，没有账号时为空。
    fn remove_at(path: &Path, key: &str) -> Result<Self, String> {
        Self::edit(path, |all| {
            all.profiles.retain(|p| p.key() != key);
            let stale = match all.active.as_deref() {
                Some(ALL_MAILBOXES) => all.profiles.len() < 2,
                Some(active) => !all.profiles.iter().any(|p| p.key() == active),
                None => false,
            };
            if stale {
                all.active = all.profiles.first().map(Profile::key);
            }
            Ok(())
        })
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
    fn account_registry_keeps_both_profiles_and_the_last_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("accounts.json");
        let first =
            Profile::form(false, "First@example.com", "", tmp.path().to_str().unwrap()).unwrap();
        let mut second = Profile::form(true, "second@example.com", "application-id", "").unwrap();
        Accounts::update(&path, &first.key(), Some(&first)).unwrap();
        Accounts::update(&path, &second.key(), Some(&second)).unwrap();
        second.dir = tmp.path().join("changed");
        Accounts::update(&path, &second.key(), Some(&second)).unwrap();
        Accounts::update(&path, &first.key(), None).unwrap();
        let restored = Accounts::read(&path).unwrap();
        assert_eq!(restored.profiles, vec![first.clone(), second.clone()]);
        assert_eq!(restored.current(), Some(&first));
        assert_eq!(
            restored.selected_profiles().as_slice(),
            std::slice::from_ref(&first)
        );
        Accounts::update(&path, ALL_MAILBOXES, None).unwrap();
        assert_eq!(
            Accounts::read(&path).unwrap().selected_profiles(),
            [first.clone(), second]
        );
        std::fs::write(&path, b"{").unwrap();
        assert!(Accounts::update(&path, &first.key(), None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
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
    fn removing_the_active_account_selects_a_remaining_one() {
        let (_tmp, path, p) = registry(&["a@example.com", "b@example.com", "c@example.com"]);
        // 移除没有在用的账号：当前账号不变。
        Accounts::update(&path, &p[0].key(), None).unwrap();
        let all = Accounts::remove_at(&path, &p[2].key()).unwrap();
        assert_eq!(all.profiles, [p[0].clone(), p[1].clone()]);
        assert_eq!(all.active, Some(p[0].key()));
        // 移除正在用的账号：改用剩下的第一个。
        let all = Accounts::remove_at(&path, &p[0].key()).unwrap();
        assert_eq!(all.active, Some(p[1].key()));
        assert_eq!(Accounts::read(&path).unwrap(), all);
        // 移除最后一个：清单和当前账号都为空。
        let all = Accounts::remove_at(&path, &p[1].key()).unwrap();
        assert!(all.profiles.is_empty() && all.active.is_none());
        assert!(all.selected_profiles().is_empty());
        // 再移除一次不报错。
        assert_eq!(Accounts::remove_at(&path, &p[1].key()).unwrap(), all);
    }

    #[test]
    fn the_all_mailboxes_view_survives_only_while_two_accounts_remain() {
        let (_tmp, path, p) = registry(&["a@example.com", "b@example.com", "c@example.com"]);
        Accounts::update(&path, ALL_MAILBOXES, None).unwrap();
        let all = Accounts::remove_at(&path, &p[1].key()).unwrap();
        assert_eq!(all.active.as_deref(), Some(ALL_MAILBOXES));
        assert_eq!(all.selected_profiles(), [p[0].clone(), p[2].clone()]);
        let all = Accounts::remove_at(&path, &p[0].key()).unwrap();
        assert_eq!(all.active, Some(p[2].key()));
        assert_eq!(all.selected_profiles(), [p[2].clone()]);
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
