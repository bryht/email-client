//! 卸载时的清理。安装包的卸载程序在删除文件前运行
//! `letterdesk-desktop --uninstall-cleanup [--remove-data]`。
//!
//! - 总是取消“开机时启动”；
//! - 用户选择删除本地数据时，再删除各账号保存在系统凭据管理器中的登录凭据、默认位置的邮件缓存
//!   和配置目录（账号清单、设置）。用户自己指定的缓存目录可能还有其他文件，保留不删。
use mail_sync::credentials::{SecretStore, forget};
use std::path::{Path, PathBuf};

pub const FLAG: &str = "--uninstall-cleanup";
pub const REMOVE_DATA: &str = "--remove-data";

/// 默认缓存根目录（`%LOCALAPPDATA%\Letterdesk`）。
fn data_root() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("Letterdesk"))
}

pub fn run(remove_data: bool) -> Result<(), String> {
    let mut errors = Vec::new();
    #[cfg(windows)]
    if let Err(e) = crate::tray::autostart::set(false) {
        errors.push(t!(
            "取消开机启动失败：{e}",
            "Could not turn off start at sign-in: {e}"
        ));
    }
    if remove_data {
        let accounts: Vec<(String, PathBuf)> = crate::accounts::Accounts::load()
            .map(|a| {
                a.profiles
                    .into_iter()
                    .map(|p| (p.account.address().to_owned(), p.dir))
                    .collect()
            })
            .unwrap_or_default();
        let store = mail_sync::credentials::KeyringStore::for_desktop_account(true);
        errors.extend(remove(
            &accounts,
            store,
            data_root().as_deref(),
            crate::settings::config_dir().as_deref(),
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("；"))
    }
}

/// 删除凭据、默认位置下的缓存和配置目录，返回出错的项目。
fn remove(
    accounts: &[(String, PathBuf)],
    store: &dyn SecretStore,
    data_root: Option<&Path>,
    config_dir: Option<&Path>,
) -> Vec<String> {
    let mut errors = Vec::new();
    for (address, _) in accounts {
        if let Err(e) = forget(store, address) {
            errors.push(t!(
                "{address} 的凭据：{e}",
                "Credentials for {address}: {e}"
            ));
        }
    }
    for dir in [data_root, config_dir].into_iter().flatten() {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => errors.push(format!("{}：{e}", dir.display())),
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_sync::credentials::{MemoryStore, load_gmail_password, save_gmail_password};

    #[test]
    fn removes_credentials_and_default_folders_but_keeps_custom_caches() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("local/Letterdesk");
        let config = root.path().join("roaming/Letterdesk");
        let custom = root.path().join("Documents/mail");
        for dir in [&data.join("mailboxes/gmail-a"), &config, &custom] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("keep.txt"), b"x").unwrap();
        }
        let store = MemoryStore::default();
        save_gmail_password(&store, "a@example.com", "secret").unwrap();
        save_gmail_password(&store, "b@example.com", "secret").unwrap();
        let accounts = vec![
            ("a@example.com".to_owned(), data.join("mailboxes/gmail-a")),
            ("b@example.com".to_owned(), custom.clone()),
        ];
        let errors = remove(&accounts, &store, Some(&data), Some(&config));
        assert!(errors.is_empty(), "{errors:?}");
        for address in ["a@example.com", "b@example.com"] {
            assert_eq!(load_gmail_password(&store, address).unwrap(), None);
        }
        assert!(!data.exists() && !config.exists());
        assert!(custom.join("keep.txt").exists(), "用户指定的目录保留");
        // 再运行一次（已删除）不报错。
        assert!(remove(&accounts, &store, Some(&data), Some(&config)).is_empty());
    }
}
