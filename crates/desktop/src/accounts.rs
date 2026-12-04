//! 桌面账号清单只记录连接参数、缓存目录及上次打开的账号。
use crate::lang::tr;
use crate::settings::config_dir;
use mail_sync::account::AccountConfig;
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
            dirs::data_local_dir()
                .ok_or(tr(
                    "找不到本机数据目录，请填写缓存目录",
                    "Cannot find the local data folder. Enter a cache folder",
                ))?
                .join("Letterdesk")
                .join("mailboxes")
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

#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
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
}
