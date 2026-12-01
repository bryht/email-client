use crate::accounts::{ALL_MAILBOXES, Accounts, Profile};
use dioxus::prelude::*;
use mail_sync::account::AccountConfig;
use mail_sync::credentials::KeyringStore;

#[component]
pub fn AccountPanel(
    accounts: Accounts,
    active: Option<String>,
    suggested: Option<Profile>,
    on_selected: EventHandler<Accounts>,
    on_close: EventHandler<()>,
) -> Element {
    let mut source = use_signal(|| suggested);
    let mut form_version = use_signal(|| 0u64);
    let busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let form = rsx! { AccountForm {key:"{form_version}",source:source(),busy,error,on_selected} };
    rsx! {
        div { class:"account-backdrop",
            section { class:"account-dialog", role:"dialog", onkeydown:move |e| {if e.key()==Key::Escape && !busy(){on_close.call(())}}, "aria-modal":"true", "aria-labelledby":"account-title",
                header { h2 { id:"account-title", "邮箱账号" }
                    button { class:"ghost", autofocus:true, disabled:busy(), onclick:move |_|on_close.call(()), "关闭" }
                }
                if accounts.profiles.len() >= 2 {
                    div { class:"account-item",
                        span { "全部邮箱" }
                        if active.as_deref()==Some(ALL_MAILBOXES) {
                            span { class:"ai-note", "当前视图" }
                        } else {
                            button { class:"ghost small", disabled:busy(), onclick:move |_| {
                                match Accounts::activate(ALL_MAILBOXES) {Ok(all)=>on_selected.call(all),Err(e)=>error.set(Some(e))}
                            }, "查看全部邮箱" }
                        }
                    }
                }
                for profile in accounts.profiles {
                    div { class:"account-item", key:"{profile.key()}",
                        span {
                            "{profile.account.address()}"
                            small {class:"account-provider", "{profile.provider()}"}
                        }
                        if active.as_ref()==Some(&profile.key()) {
                            span { class:"ai-note", "当前邮箱" }
                        } else {
                            button { class:"ghost small", disabled:busy(), onclick:{
                                let p=profile.clone();
                                move |_| match Accounts::activate(&p.key()){Ok(all)=>on_selected.call(all),Err(e)=>error.set(Some(e))}
                            },"切换" }
                        }
                        ProfileSetting { profile: profile.clone(), aliases: false, busy, on_selected, error }
                        ProfileSetting { profile: profile.clone(), aliases: true, busy, on_selected, error }
                        button { class:"ghost small", disabled:busy(), onclick:move |_| {
                            source.set(Some(profile.clone()));
                            form_version+=1;
                            error.set(None);
                        }, "重新连接" }
                    }
                }
                {form}
            }
        }
    }
}

#[component]
fn ProfileSetting(
    aliases: bool,
    profile: Profile,
    busy: Signal<bool>,
    on_selected: EventHandler<Accounts>,
    mut error: Signal<Option<String>>,
) -> Element {
    let key = profile.key();
    let (label, field, initial) = if aliases {
        (
            "别名",
            "已有邮箱别名（每行一个地址）",
            profile.aliases.join("\n"),
        )
    } else {
        ("签名", "邮件签名", profile.signature.clone())
    };
    let save = move |event: FormEvent| {
        event.prevent_default();
        let Some(FormValue::Text(value)) = event.get_first("value") else {
            error.set(Some(format!("读取{label}失败，请重试")));
            return;
        };
        match Accounts::edit_profile(&key, |profile| {
            if aliases {
                profile.set_aliases(&value)
            } else {
                profile.signature = value.trim().to_owned();
                Ok(())
            }
        }) {
            Ok(all) => on_selected.call(all),
            Err(message) => error.set(Some(message)),
        }
    };
    rsx! {
        details {
            summary { aria_label: "编辑 {profile.account.address()} 的{label}", "{label}" }
            form { onsubmit: save,
                label { "{field}"
                    textarea { name: "value", disabled: busy(), initial_value: initial }
                }
                button { r#type: "submit", class: "ghost small", disabled: busy(), "保存{label}" }
            }
        }
    }
}

#[component]
fn AccountForm(
    source: Option<Profile>,
    mut busy: Signal<bool>,
    mut error: Signal<Option<String>>,
    on_selected: EventHandler<Accounts>,
) -> Element {
    let source = use_signal(|| source);
    let mut outlook = use_signal(|| {
        source
            .peek()
            .as_ref()
            .is_some_and(|p| matches!(p.account, AccountConfig::Outlook { .. }))
    });
    let mut address = use_signal(|| {
        source
            .peek()
            .as_ref()
            .map(|p| p.account.address().to_owned())
            .unwrap_or_default()
    });

    let mut downloaded = use_signal(|| None::<usize>);
    let mut password_version = use_signal(|| 0u64);
    let client_id = use_hook(|| match source.peek().as_ref().map(|p| &p.account) {
        Some(AccountConfig::Outlook { client_id, .. }) => client_id.clone(),
        _ => mail_sync::oauth::DEFAULT_OUTLOOK_CLIENT_ID.to_owned(),
    });
    let directory = use_hook(|| {
        source
            .peek()
            .as_ref()
            .map(|p| p.dir.to_string_lossy().into_owned())
            .unwrap_or_default()
    });

    let connect = move |event: FormEvent| {
        event.prevent_default();
        if busy() {
            return;
        }
        let field = |name| match event.get_first(name) {
            Some(FormValue::Text(value)) => value,
            _ => String::new(),
        };
        let mut profile = match Profile::form(
            outlook(),
            &field("address"),
            &field("client_id"),
            &field("directory"),
        ) {
            Ok(p) => p,
            Err(e) => {
                error.set(Some(e));
                return;
            }
        };
        if let Some(prior) = &*source.peek()
            && prior.key() == profile.key()
        {
            match (&mut profile.account, &prior.account) {
                (
                    AccountConfig::Gmail { mock, days, .. },
                    AccountConfig::Gmail {
                        mock: old,
                        days: window,
                        ..
                    },
                ) => {
                    mock.clone_from(old);
                    *days = *window;
                }
                (
                    AccountConfig::Outlook { base, days, .. },
                    AccountConfig::Outlook {
                        base: old,
                        days: window,
                        ..
                    },
                ) => {
                    *days = *window;
                    base.clone_from(old)
                }
                _ => (),
            }
        }
        let secret = field("password");
        password_version += 1;
        if !outlook() && secret.trim().is_empty() {
            error.set(Some("请输入 Gmail 应用专用密码".into()));
            return;
        }
        downloaded.set(None);
        busy.set(true);
        error.set(None);
        spawn(async move {
            let (tx, rx) = futures_channel::oneshot::channel();
            let (counts, mut updates) = futures_channel::mpsc::unbounded();
            std::thread::spawn(move || {
                let result = profile
                    .account
                    .connect_with_progress(
                        &KeyringStore,
                        &profile.dir,
                        secret.trim(),
                        &mut |count| {
                            let _ = counts.unbounded_send(count);
                        },
                    )
                    .map_err(|e| e.to_string())
                    .and_then(|_| Accounts::register(&profile));
                let _ = tx.send(result);
            });
            use futures_util::StreamExt;
            while let Some(count) = updates.next().await {
                downloaded.set(Some(count));
            }
            let result = rx.await;
            busy.set(false);
            match result {
                Ok(Ok(all)) => on_selected.call(all),
                Ok(Err(e)) => error.set(Some(e)),
                Err(_) => error.set(Some("连接账号的后台任务意外结束".into())),
            }
        });
    };
    rsx! {
                form { onsubmit:connect,
                    fieldset { disabled:busy(),
                        legend { "连接邮箱" }
                        label { "邮箱服务"
                            select { value:if outlook() {"outlook"} else {"gmail"}, onchange:move |e| {outlook.set(e.value()=="outlook");error.set(None);},
                                option {value:"gmail","Gmail"} option {value:"outlook","Outlook / Microsoft 365"}
                            }
                        }
                        label { "邮箱地址"
                            input { name:"address", r#type:"email", required:true, initial_value:address, oninput:move|e|address.set(e.value()) }
                        }
                        if outlook() {
                            label { "微软应用客户端 ID"
                                input {name:"client_id",required:true, initial_value:client_id}
                            }
                            p { class:"ai-note","连接时会在系统浏览器打开微软登录页。单位账号可能需要管理员批准。" }
                        } else {
                            label { "应用专用密码"
                                input {key:"{password_version}",name:"password",r#type:"password", required:true, autocomplete:"off"}
                            }
                            p { class:"ai-note","开启 Google 两步验证后可创建应用专用密码。部分单位账号和高级保护账号不支持此方式。" }
                        }
                        if let Some(endpoint)=source.read().as_ref().filter(|p|p.account.address().eq_ignore_ascii_case(address().trim())).and_then(|p|match &p.account {
                            AccountConfig::Gmail{mock,..} if !outlook()=>mock.as_ref(),
                            AccountConfig::Outlook{base,..} if outlook()=>base.as_ref(),
                            _=>None
                        }) { p {class:"ai-note","使用账号文件指定的模拟服务 {endpoint}"} }
                        label { "本地邮箱目录（可选）"
                            input { name:"directory", initial_value:directory, placeholder:"默认使用此账号独立的数据目录" }
                        }
                        button { r#type:"submit", class:"primary", if busy() { if let Some(count) = downloaded() {"本次已下载 {count} 封…"} else {"正在连接并同步…"} } else {"连接邮箱"} }
                    }
                    if let Some(message)=error() { p {class:"send-status error",role:"alert","{message}"} }
                }
    }
}
