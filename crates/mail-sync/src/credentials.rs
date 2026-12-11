//! 凭据保存：Outlook 的令牌与 Gmail 的应用专用密码存入系统凭据管理器
//! （Windows 凭据管理器、macOS 钥匙串、Linux Secret Service），不写入任何文件。
//!
//! 通过 [`SecretStore`] 抽象，测试时用内存实现。

use crate::SyncError;
use crate::oauth::Tokens;
use std::collections::HashMap;
use std::sync::Mutex;

/// 凭据在系统凭据管理器中的服务名。
pub const SERVICE: &str = "Parley";
/// 改名前（Letterdesk）的服务名。读取时找不到新条目就读旧条目，并把它移到新服务名下。
const LEGACY_SERVICE: &str = "Letterdesk";

/// 保存机密字符串的地方。
pub trait SecretStore {
    fn gmail_password(&self, address: &str) -> Result<Option<String>, SyncError> {
        match std::env::var("PARLEY_GMAIL_APP_PASSWORD") {
            Ok(p) if !p.trim().is_empty() => Ok(Some(p)),
            _ => self.get(&gmail_key(address)),
        }
    }

    fn get(&self, key: &str) -> Result<Option<String>, SyncError>;
    fn set(&self, key: &str, value: &str) -> Result<(), SyncError>;
    /// 删除；不存在时不报错。
    fn delete(&self, key: &str) -> Result<(), SyncError>;
}

fn credential_err(e: keyring::Error) -> SyncError {
    SyncError::Credential(e.to_string())
}

/// 系统凭据管理器。
#[derive(Debug, Default, Clone, Copy)]
pub struct KeyringStore;

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Result<Option<String>, SyncError> {
        get_or_migrate(&OsKeyring(SERVICE), &OsKeyring(LEGACY_SERVICE), key)
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SyncError> {
        chunked_set(&OsKeyring(SERVICE), key, value)
    }

    fn delete(&self, key: &str) -> Result<(), SyncError> {
        chunked_delete(&OsKeyring(SERVICE), key)?;
        chunked_delete(&OsKeyring(LEGACY_SERVICE), key)
    }
}

/// 读取 `current` 中的值；没有时读取 `legacy` 中的值，复制到 `current` 后删除旧条目。
fn get_or_migrate(
    current: &dyn RawStore,
    legacy: &dyn RawStore,
    key: &str,
) -> Result<Option<String>, SyncError> {
    if let Some(value) = chunked_get(current, key)? {
        return Ok(Some(value));
    }
    let Some(value) = chunked_get(legacy, key)? else {
        return Ok(None);
    };
    chunked_set(current, key, &value)?;
    // 删除旧条目失败不影响使用：之后会先读到新条目。
    let _ = chunked_delete(legacy, key);
    Ok(Some(value))
}

/// 系统凭据管理器中的单个条目，不做分段。
trait RawStore {
    fn read(&self, key: &str) -> Result<Option<String>, SyncError>;
    fn write(&self, key: &str, value: &str) -> Result<(), SyncError>;
    /// 删除；不存在时不报错。
    fn remove(&self, key: &str) -> Result<(), SyncError>;
}

/// 系统凭据管理器中某个服务名下的条目。
struct OsKeyring(&'static str);

impl RawStore for OsKeyring {
    fn read(&self, key: &str) -> Result<Option<String>, SyncError> {
        let entry = keyring::Entry::new(self.0, key).map_err(credential_err)?;
        match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(credential_err(e)),
        }
    }

    fn write(&self, key: &str, value: &str) -> Result<(), SyncError> {
        keyring::Entry::new(self.0, key)
            .and_then(|e| e.set_password(value))
            .map_err(credential_err)
    }

    fn remove(&self, key: &str) -> Result<(), SyncError> {
        let entry = keyring::Entry::new(self.0, key).map_err(credential_err)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(credential_err(e)),
        }
    }
}

// Windows 凭据管理器每条最多 2560 字节（UTF-16），微软的令牌会超过这个长度，
// 所以长的值分段保存：主条目记下段数，各段存在 `键#序号` 下。
/// 每段的字符数：每个字符最多占 4 字节 UTF-16，600 个字符仍低于 2560 字节。
const CHUNK_CHARS: usize = 600;
const CHUNK_HEADER: &str = "parley-chunks:";
/// 改名前写入的分段条目的主条目前缀。
const LEGACY_CHUNK_HEADER: &str = "letterdesk-chunks:";

fn part_key(key: &str, index: usize) -> String {
    format!("{key}#{index}")
}

fn chunk_count(head: &str) -> Option<usize> {
    head.strip_prefix(CHUNK_HEADER)
        .or_else(|| head.strip_prefix(LEGACY_CHUNK_HEADER))?
        .parse()
        .ok()
}

fn chunked_get(raw: &dyn RawStore, key: &str) -> Result<Option<String>, SyncError> {
    let Some(head) = raw.read(key)? else {
        return Ok(None);
    };
    let Some(count) = chunk_count(&head) else {
        return Ok(Some(head));
    };
    let mut value = String::new();
    for index in 0..count {
        let part = raw.read(&part_key(key, index))?.ok_or_else(|| {
            SyncError::Credential(mail_core::i18n::tr("系统凭据管理器中的凭据不完整，请重新连接账号", "The credentials in the system credential store are incomplete. Please reconnect the account").into())
        })?;
        value.push_str(&part);
    }
    Ok(Some(value))
}

fn chunked_set(raw: &dyn RawStore, key: &str, value: &str) -> Result<(), SyncError> {
    let old = raw.read(key)?.as_deref().and_then(chunk_count).unwrap_or(0);
    let chars: Vec<char> = value.chars().collect();
    let parts: Vec<String> = if chars.len() <= CHUNK_CHARS && chunk_count(value).is_none() {
        Vec::new()
    } else {
        chars
            .chunks(CHUNK_CHARS)
            .map(|c| c.iter().collect())
            .collect()
    };
    for (index, part) in parts.iter().enumerate() {
        raw.write(&part_key(key, index), part)?;
    }
    if parts.is_empty() {
        raw.write(key, value)?;
    } else {
        raw.write(key, &format!("{CHUNK_HEADER}{}", parts.len()))?;
    }
    for index in parts.len()..old {
        raw.remove(&part_key(key, index))?;
    }
    Ok(())
}

fn chunked_delete(raw: &dyn RawStore, key: &str) -> Result<(), SyncError> {
    let count = raw.read(key)?.as_deref().and_then(chunk_count).unwrap_or(0);
    for index in 0..count {
        raw.remove(&part_key(key, index))?;
    }
    raw.remove(key)
}

/// 已在桌面验证的账号始终使用该地址的凭据，命令行的全局覆盖值只用于显式启动的连接。
struct SavedKeyring;

impl SecretStore for SavedKeyring {
    fn gmail_password(&self, address: &str) -> Result<Option<String>, SyncError> {
        load_gmail_password(&KeyringStore, address)
    }
    fn get(&self, key: &str) -> Result<Option<String>, SyncError> {
        KeyringStore.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SyncError> {
        KeyringStore.set(key, value)
    }
    fn delete(&self, key: &str) -> Result<(), SyncError> {
        KeyringStore.delete(key)
    }
}

impl KeyringStore {
    pub fn for_desktop_account(registered: bool) -> &'static dyn SecretStore {
        if registered {
            &SavedKeyring
        } else {
            &KeyringStore
        }
    }
}

/// 内存中的存储，用于测试。
#[derive(Debug, Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, SyncError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SyncError> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), SyncError> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        Ok(())
    }
}

fn outlook_key(account: &str) -> String {
    format!("outlook:{}", account.trim().to_lowercase())
}

fn gmail_key(account: &str) -> String {
    format!("gmail:{}", account.trim().to_lowercase())
}

/// 保存 Outlook 令牌。刷新令牌每次使用后都会更换，同步结束后应再次保存。
pub fn save_outlook_tokens(
    store: &dyn SecretStore,
    account: &str,
    tokens: &Tokens,
) -> Result<(), SyncError> {
    let json = serde_json::to_string(tokens).map_err(|e| SyncError::Credential(e.to_string()))?;
    store.set(&outlook_key(account), &json)
}

pub fn load_outlook_tokens(
    store: &dyn SecretStore,
    account: &str,
) -> Result<Option<Tokens>, SyncError> {
    match store.get(&outlook_key(account))? {
        Some(json) => Ok(serde_json::from_str(&json).ok()),
        None => Ok(None),
    }
}

pub fn save_gmail_password(
    store: &dyn SecretStore,
    account: &str,
    password: &str,
) -> Result<(), SyncError> {
    store.set(&gmail_key(account), password)
}

pub fn load_gmail_password(
    store: &dyn SecretStore,
    account: &str,
) -> Result<Option<String>, SyncError> {
    store.get(&gmail_key(account))
}

/// 删除某个地址在 Outlook 下保存的令牌，不影响同一地址的 Gmail 凭据。
pub fn forget_outlook(store: &dyn SecretStore, account: &str) -> Result<(), SyncError> {
    store.delete(&outlook_key(account))
}

/// 删除某个地址在 Gmail 下保存的凭据（Google 授权和应用专用密码），不影响同一地址的 Outlook 令牌。
pub fn forget_gmail(store: &dyn SecretStore, account: &str) -> Result<(), SyncError> {
    store.delete(&crate::google::credential_key(account))?;
    store.delete(&gmail_key(account))
}

/// 删除某个账号保存的全部凭据。
pub fn forget(store: &dyn SecretStore, account: &str) -> Result<(), SyncError> {
    forget_outlook(store, account)?;
    forget_gmail(store, account)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_passwords_round_trip_per_account() {
        let store = MemoryStore::default();
        let tokens = Tokens {
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: 42,
            scope: None,
        };
        assert_eq!(
            load_outlook_tokens(&store, "Lin@Example.com").unwrap(),
            None
        );
        save_outlook_tokens(&store, "Lin@Example.com", &tokens).unwrap();
        // 地址不区分大小写。
        assert_eq!(
            load_outlook_tokens(&store, "lin@example.com").unwrap(),
            Some(tokens)
        );
        save_gmail_password(&store, "lin@example.com", "abcd efgh ijkl mnop").unwrap();
        assert_eq!(
            load_gmail_password(&store, "LIN@example.com")
                .unwrap()
                .as_deref(),
            Some("abcd efgh ijkl mnop")
        );
        assert_eq!(
            load_gmail_password(&store, "other@example.com").unwrap(),
            None
        );
        forget(&store, "lin@example.com").unwrap();
        assert_eq!(
            load_outlook_tokens(&store, "lin@example.com").unwrap(),
            None
        );
        assert_eq!(
            load_gmail_password(&store, "lin@example.com").unwrap(),
            None
        );
        // 删除不存在的凭据不报错。
        forget(&store, "lin@example.com").unwrap();
    }

    #[test]
    fn forgetting_one_provider_keeps_the_other_providers_credentials() {
        let store = MemoryStore::default();
        let tokens = Tokens {
            access_token: "a".into(),
            refresh_token: "r".into(),
            expires_at: 42,
            scope: None,
        };
        let address = "lin@example.com";
        save_outlook_tokens(&store, address, &tokens).unwrap();
        save_gmail_password(&store, address, "abcd efgh ijkl mnop").unwrap();
        store
            .set(&crate::google::credential_key(address), "grant")
            .unwrap();

        forget_gmail(&store, "Lin@Example.com").unwrap();
        assert_eq!(load_gmail_password(&store, address).unwrap(), None);
        assert_eq!(
            store.get(&crate::google::credential_key(address)).unwrap(),
            None
        );
        assert_eq!(
            load_outlook_tokens(&store, address).unwrap(),
            Some(tokens),
            "Outlook 令牌保留"
        );

        save_gmail_password(&store, address, "abcd efgh ijkl mnop").unwrap();
        forget_outlook(&store, address).unwrap();
        assert_eq!(load_outlook_tokens(&store, address).unwrap(), None);
        assert!(load_gmail_password(&store, address).unwrap().is_some());
        // 重复删除不报错。
        forget_outlook(&store, address).unwrap();
    }

    /// 和 Windows 一样限制每条 2560 字节（UTF-16）的存储。
    #[derive(Default)]
    struct LimitedStore(Mutex<HashMap<String, String>>);

    impl RawStore for LimitedStore {
        fn read(&self, key: &str) -> Result<Option<String>, SyncError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn write(&self, key: &str, value: &str) -> Result<(), SyncError> {
            if value.encode_utf16().count() * 2 > 2560 {
                return Err(SyncError::Credential("longer than platform limit".into()));
            }
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn remove(&self, key: &str) -> Result<(), SyncError> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn long_secrets_are_split_under_the_platform_limit() {
        let raw = LimitedStore::default();
        let long = format!("{}😀{}", "t".repeat(3000), "令牌".repeat(700));
        chunked_set(&raw, "outlook:a", &long).unwrap();
        assert_eq!(chunked_get(&raw, "outlook:a").unwrap(), Some(long));
        let parts = raw.0.lock().unwrap().len();
        assert!(parts > 2, "expected several entries, got {parts}");

        // 变短后不留下多余的分段。
        chunked_set(&raw, "outlook:a", "short").unwrap();
        assert_eq!(
            chunked_get(&raw, "outlook:a").unwrap().as_deref(),
            Some("short")
        );
        assert_eq!(raw.0.lock().unwrap().len(), 1);

        chunked_set(&raw, "outlook:a", &"x".repeat(5000)).unwrap();
        chunked_delete(&raw, "outlook:a").unwrap();
        assert!(raw.0.lock().unwrap().is_empty());
        assert_eq!(chunked_get(&raw, "outlook:a").unwrap(), None);
    }

    #[test]
    fn credentials_saved_under_the_old_name_are_moved_on_first_read() {
        let (current, legacy) = (LimitedStore::default(), LimitedStore::default());
        let long = "t".repeat(2000);
        // 改名前的版本写入的条目：一条短的，一条分段的。
        legacy.write("gmail:a", "secret").unwrap();
        legacy.write("outlook:a", "letterdesk-chunks:4").unwrap();
        for (index, part) in long.as_bytes().chunks(CHUNK_CHARS).enumerate() {
            legacy
                .write(
                    &part_key("outlook:a", index),
                    std::str::from_utf8(part).unwrap(),
                )
                .unwrap();
        }
        assert_eq!(
            get_or_migrate(&current, &legacy, "gmail:a")
                .unwrap()
                .as_deref(),
            Some("secret")
        );
        assert_eq!(
            get_or_migrate(&current, &legacy, "outlook:a").unwrap(),
            Some(long.clone())
        );
        assert!(legacy.0.lock().unwrap().is_empty(), "旧条目已删除");
        assert_eq!(
            chunked_get(&current, "gmail:a").unwrap().as_deref(),
            Some("secret")
        );
        assert_eq!(chunked_get(&current, "outlook:a").unwrap(), Some(long));
        assert_eq!(get_or_migrate(&current, &legacy, "none").unwrap(), None);
    }

    #[test]
    fn a_missing_part_is_reported() {
        let raw = LimitedStore::default();
        chunked_set(&raw, "k", &"x".repeat(2000)).unwrap();
        raw.remove(&part_key("k", 1)).unwrap();
        assert!(chunked_get(&raw, "k").is_err());
    }

    #[test]
    fn corrupted_token_entry_is_treated_as_missing() {
        let store = MemoryStore::default();
        store.set(&outlook_key("x@y.z"), "not json").unwrap();
        assert_eq!(load_outlook_tokens(&store, "x@y.z").unwrap(), None);
    }
}
