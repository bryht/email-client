//! 新邮件的系统通知（PLAN 第 3 节）。Windows 上显示系统 Toast，点通知回到 Letterdesk 并打开这封邮件；
//! 其他平台暂不显示。窗口在前台时不打扰。
use crate::collection::Batch;
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Mutex, OnceLock};

/// 一封要通知的新邮件。`account` 是收到它的邮箱地址，`id` 是该邮箱中的标识。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMail {
    pub account: String,
    pub id: String,
    pub from: String,
    pub subject: String,
}

/// 同步后新出现、在收件箱中未读、且不是自己发出的邮件。
/// 同步前邮箱是空的（首次同步）时不通知，以免一次弹出整个邮箱。
pub fn fresh_mail(
    account: &str,
    before: &Batch,
    after: &Batch,
    unread: &BTreeSet<String>,
    me: &[String],
) -> Vec<NewMail> {
    if before.is_empty() {
        return Vec::new();
    }
    let known: HashSet<&str> = before.iter().map(|(_, id)| id.as_str()).collect();
    let mut found: Vec<_> = after
        .iter()
        .filter(|(email, id)| {
            !known.contains(id.as_str())
                && unread.contains(&format!("{id}.eml"))
                && !me
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(email.from.address.trim()))
        })
        .collect();
    found.sort_by_key(|(email, _)| std::cmp::Reverse(email.timestamp));
    found
        .into_iter()
        .map(|(email, id)| NewMail {
            account: account.to_owned(),
            id: id.clone(),
            from: email.from.display_name().to_owned(),
            subject: email.subject.clone(),
        })
        .collect()
}

/// 通知的标题和正文：一封时写发件人和主题，多封时合并为一条。
pub fn summary(mail: &[NewMail]) -> Option<(String, String)> {
    match mail {
        [] => None,
        [one] => Some((one.from.clone(), one.subject.clone())),
        many => {
            let mut senders: Vec<&str> = Vec::new();
            for m in many {
                if !senders.contains(&m.from.as_str()) {
                    senders.push(&m.from);
                }
            }
            let mut text = senders
                .iter()
                .take(3)
                .copied()
                .collect::<Vec<_>>()
                .join(crate::lang::tr("、", ", "));
            if senders.len() > 3 {
                text.push_str(crate::lang::tr(" 等", " and others"));
            }
            Some((t!("{} 封新邮件", "{} new messages", many.len()), text))
        }
    }
}

type Activation = (String, String);
type Channel = (
    UnboundedSender<Activation>,
    Mutex<Option<UnboundedReceiver<Activation>>>,
);

fn channel() -> &'static Channel {
    static CHANNEL: OnceLock<Channel> = OnceLock::new();
    CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

/// 只能取一次：由界面根组件持有，接收被点击的通知（邮箱地址, 邮件标识）。
pub fn take_activation_receiver() -> Option<UnboundedReceiver<Activation>> {
    channel().1.lock().ok()?.take()
}

/// 显示通知；多封时点击打开最新的一封。
pub fn show(mail: &[NewMail]) {
    let Some((title, text)) = summary(mail) else {
        return;
    };
    let target = (mail[0].account.clone(), mail[0].id.clone());
    platform::show(&title, &text, target);
}

#[cfg(windows)]
mod platform {
    use super::Activation;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use tauri_winrt_notification::{Duration, Toast};

    thread_local! {
        // 通知对象释放后点击回调可能不再触发，保留最近几条。
        static SHOWN: RefCell<VecDeque<Toast>> = const { RefCell::new(VecDeque::new()) };
    }

    pub fn show(title: &str, text: &str, target: Activation) {
        let sender = super::channel().0.clone();
        // 安装版使用开始菜单快捷方式登记的 Letterdesk 身份；直接运行的开发版没有登记，借用 PowerShell 的身份。
        let app_id = if crate::identity::installed() {
            crate::identity::APP_ID
        } else {
            Toast::POWERSHELL_APP_ID
        };
        let toast = Toast::new(app_id)
            .title(title)
            .text1(text)
            .text2(mail_core::APP_NAME)
            .duration(Duration::Short)
            .on_activated(move |_| {
                let _ = sender.unbounded_send(target.clone());
                Ok(())
            });
        if let Err(e) = toast.show() {
            eprintln!(
                "{}",
                t!(
                    "无法显示新邮件通知：{e}",
                    "Cannot show the new mail notification: {e}"
                )
            );
            return;
        }
        SHOWN.with(|shown| {
            let mut shown = shown.borrow_mut();
            shown.push_back(toast);
            while shown.len() > 8 {
                shown.pop_front();
            }
        });
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn show(_title: &str, _text: &str, _target: super::Activation) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_core::Email;

    fn mail(from: &str, subject: &str, date: &str) -> Email {
        Email::parse(
            format!(
                "From: {from}\r\nTo: lin@example.com\r\nSubject: {subject}\r\nDate: {date}\r\n\r\nx"
            )
            .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn only_new_unread_mail_from_others_after_the_first_sync() {
        let old = mail(
            "Maya <maya@example.com>",
            "Old",
            "Mon, 30 Nov 2026 09:00:00 +0000",
        );
        let before: Batch = vec![(old.clone(), "a".into())];
        let after: Batch = vec![
            (old, "a".into()),
            (
                mail(
                    "Alex <alex@example.com>",
                    "Read already",
                    "Tue, 1 Dec 2026 08:00:00 +0000",
                ),
                "b".into(),
            ),
            (
                mail(
                    "Lin <LIN@example.com>",
                    "Mine",
                    "Tue, 1 Dec 2026 09:00:00 +0000",
                ),
                "c".into(),
            ),
            (
                mail(
                    "Dana <dana@example.com>",
                    "Report",
                    "Tue, 1 Dec 2026 10:00:00 +0000",
                ),
                "d".into(),
            ),
            (
                mail(
                    "Erin <erin@example.com>",
                    "Budget",
                    "Tue, 1 Dec 2026 11:00:00 +0000",
                ),
                "e".into(),
            ),
        ];
        let unread: BTreeSet<String> = ["a.eml", "c.eml", "d.eml", "e.eml"]
            .map(String::from)
            .into();
        let me = ["lin@example.com".to_owned()];
        let found = fresh_mail("lin@example.com", &before, &after, &unread, &me);
        let ids: Vec<_> = found.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["e", "d"]);
        assert_eq!(
            summary(&found),
            Some(("2 new messages".into(), "Erin, Dana".into()))
        );
        assert_eq!(summary(&found[1..]), Some(("Dana".into(), "Report".into())));
        assert!(fresh_mail("lin@example.com", &Vec::new(), &after, &unread, &me).is_empty());
    }
}
