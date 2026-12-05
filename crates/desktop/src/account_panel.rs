use crate::account_view::AccountDot;
use crate::accounts::{Accounts, PALETTE, Profile, color_indexes};
use crate::lang::tr;
use dioxus::prelude::*;
use mail_sync::account::{AccountConfig, GoogleClient};
use mail_sync::credentials::KeyringStore;

#[component]
pub fn AccountPanel(
    accounts: Accounts,
    suggested: Option<Profile>,
    /// 正在连接账号；设置窗口据此禁止关闭和切换设置项。
    busy: Signal<bool>,
    on_selected: EventHandler<Accounts>,
) -> Element {
    let mut source = use_signal(|| suggested);
    let mut form_version = use_signal(|| 0u64);
    let mut error = use_signal(|| None::<String>);
    // 正在确认是否断开的账号。
    let mut disconnecting = use_signal(|| None::<String>);
    let form = rsx! { AccountForm {key:"{form_version}",source:source(),busy,error,on_selected} };
    let colors = color_indexes(&accounts.profiles);
    let several = accounts.profiles.len() > 1;
    rsx! {
                if several {
                    p { class:"ai-note", {tr("在邮件栏顶部的邮箱切换器中选择显示哪些邮箱。", "Choose which mailboxes to show with the switcher at the top of the mail list.")} }
                }
                for (profile, color) in accounts.profiles.clone().into_iter().zip(colors) {
                  div { class:"account-entry", key:"{profile.key()}",
                    div { class:"account-item",
                        span { class:"account-title",
                            if several { AccountDot { color: PALETTE[color].0 } }
                            if !profile.name.is_empty() { b { "{profile.name}" } " " }
                            "{profile.account.address()}"
                            small {class:"account-provider", "{profile.provider()}"}
                        }
                        if several {
                            ProfileLook { profile: profile.clone(), color, others: accounts.profiles.clone(), busy, on_selected, error }
                        }
                        ProfileSetting { profile: profile.clone(), aliases: false, busy, on_selected, error }
                        ProfileSetting { profile: profile.clone(), aliases: true, busy, on_selected, error }
                        button { class:"ghost small", disabled:busy(), onclick:{
                            let p=profile.clone();
                            move |_| {
                                source.set(Some(p.clone()));
                                form_version+=1;
                                error.set(None);
                            }
                        }, {tr("重新连接", "Reconnect")} }
                        button { class:"ghost small disconnect-trigger", disabled:busy(),
                            aria_label: t!("断开 {} 的连接", "Disconnect {}", profile.account.address()),
                            onclick:{
                                let key=profile.key();
                                move |_| disconnecting.set(Some(key.clone()))
                            }, {tr("断开连接", "Disconnect")} }
                    }
                    if disconnecting().as_ref()==Some(&profile.key()) {
                        DisconnectConfirm { profile: profile.clone(), busy, on_selected,
                            on_cancel: move |_| disconnecting.set(None) }
                    }
                  }
                }
                {form}
    }
}

/// 断开账号前的确认：说明会发生什么，并可选择同时删除下载到本机的邮件。
#[component]
fn DisconnectConfirm(
    profile: Profile,
    busy: Signal<bool>,
    on_selected: EventHandler<Accounts>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut delete_mail = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let address = profile.account.address().to_owned();
    let can_delete = profile.has_default_dir();
    let kept = profile.dir.display().to_string();
    let disconnect = {
        let profile = profile.clone();
        move |_| {
            if busy() {
                return;
            }
            busy.set(true);
            failure.set(None);
            let profile = profile.clone();
            let delete_mail = delete_mail();
            spawn(async move {
                // 系统凭据管理器可能弹出授权提示，放到后台线程里，避免卡住界面。
                let (tx, rx) = futures_channel::oneshot::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(profile.disconnect(&KeyringStore, delete_mail));
                });
                let result = rx.await;
                busy.set(false);
                match result {
                    Ok(Ok(all)) => on_selected.call(all),
                    Ok(Err(e)) => failure.set(Some(e)),
                    Err(_) => failure.set(Some(
                        tr(
                            "断开账号的后台任务意外结束",
                            "Disconnecting the account stopped unexpectedly",
                        )
                        .into(),
                    )),
                }
            });
        }
    };
    rsx! {
        div { class:"disconnect-confirm", role:"group", aria_label: tr("确认断开连接", "Confirm disconnect"),
            p { {t!(
                "断开 {address}？将从本机移除这个账号和已保存的登录凭据，并停止同步。服务器上的邮件不受影响，之后可以重新连接。",
                "Disconnect {address}? This removes the account and its saved sign-in from this computer and stops syncing. Mail on the server isn't affected, and you can connect again later."
            )} }
            if can_delete {
                label {
                    input { r#type:"checkbox", checked:delete_mail(), disabled:busy(), onchange:move |e| delete_mail.set(e.checked()) }
                    {tr("同时删除已下载到本机的邮件和草稿", "Also delete mail and drafts downloaded to this computer")}
                }
            } else {
                p { class:"ai-note", {t!("已下载的邮件仍保留在你指定的目录 {kept}。", "Downloaded mail stays in the folder you chose: {kept}.")} }
            }
            div { class:"dialog-actions",
                button { class:"ghost small", r#type:"button", disabled:busy(), onclick:move |_| on_cancel.call(()), {tr("取消", "Cancel")} }
                button { class:"danger-button", r#type:"button", disabled:busy(), autofocus:true, onclick:disconnect,
                    if busy() { {tr("正在断开…", "Disconnecting…")} } else { {tr("断开连接", "Disconnect")} } }
            }
            if let Some(message)=failure() { p {class:"send-status error",role:"alert","{message}"} }
        }
    }
}

/// 账号的简称和颜色，用来在合并的邮件列表中区分各个邮箱。
#[component]
fn ProfileLook(
    profile: Profile,
    /// 当前使用的颜色（用户选的或自动分配的）。
    color: usize,
    others: Vec<Profile>,
    busy: Signal<bool>,
    on_selected: EventHandler<Accounts>,
    mut error: Signal<Option<String>>,
) -> Element {
    let key = profile.key();
    let mut picked = use_signal(|| color);
    let placeholder = {
        let mut unnamed = profile.clone();
        unnamed.name.clear();
        let others: Vec<Profile> = others
            .iter()
            .map(|p| {
                if p.key() == key {
                    unnamed.clone()
                } else {
                    p.clone()
                }
            })
            .collect();
        unnamed.short_name(&others)
    };
    let save = move |event: FormEvent| {
        event.prevent_default();
        let name = match event.get_first("name") {
            Some(FormValue::Text(value)) => value.trim().to_owned(),
            _ => String::new(),
        };
        let chosen = picked();
        match Accounts::edit_profile(&key, |profile| {
            profile.name = name.chars().take(40).collect();
            profile.color = Some(chosen);
            Ok(())
        }) {
            Ok(all) => on_selected.call(all),
            Err(message) => error.set(Some(message)),
        }
    };
    rsx! {
        details {
            summary { aria_label: t!("编辑 {} 的名称和颜色", "Edit name and color for {}", profile.account.address()), {tr("名称和颜色", "Name and color")} }
            form { onsubmit: save,
                label { {tr("简称（如“工作”“个人”）", "Short name (like Work or Personal)")}
                    input { name: "name", disabled: busy(), initial_value: profile.name.clone(), placeholder: "{placeholder}", maxlength: "40" }
                }
                fieldset { class: "color-choices", disabled: busy(),
                    legend { {tr("颜色", "Color")} }
                    for (i, &(hex, zh, en)) in PALETTE.iter().enumerate() {
                        label { key: "{i}", class: if picked() == i { "color-choice picked" } else { "color-choice" }, title: tr(zh, en),
                            input { r#type: "radio", name: "color", checked: picked() == i, aria_label: tr(zh, en),
                                onchange: move |_| picked.set(i) }
                            AccountDot { color: hex }
                        }
                    }
                }
                button { r#type: "submit", class: "ghost small", disabled: busy(), {tr("保存名称和颜色", "Save name and color")} }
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
            tr("别名", "Aliases"),
            tr(
                "已有邮箱别名（每行一个地址）",
                "Existing address aliases (one per line)",
            ),
            profile.aliases.join("\n"),
        )
    } else {
        (
            tr("签名", "Signature"),
            tr("邮件签名", "Email signature"),
            profile.signature.clone(),
        )
    };
    let lower = label.to_lowercase();
    let save = {
        let lower = lower.clone();
        move |event: FormEvent| {
            event.prevent_default();
            let Some(FormValue::Text(value)) = event.get_first("value") else {
                error.set(Some(t!(
                    "读取{label}失败，请重试",
                    "Could not read the {lower}. Please try again"
                )));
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
        }
    };
    rsx! {
        details {
            summary { aria_label: t!("编辑 {} 的{label}", "Edit {lower} for {}", profile.account.address()), "{label}" }
            form { onsubmit: save,
                label { "{field}"
                    textarea { name: "value", disabled: busy(), initial_value: initial }
                }
                button { r#type: "submit", class: "ghost small", disabled: busy(), {t!("保存{label}", "Save {lower}")} }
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
    let mut provider = use_signal(|| match source.peek().as_ref().map(|p| &p.account) {
        Some(AccountConfig::Outlook { .. }) => "outlook",
        Some(AccountConfig::Gmail {
            google_oauth: false,
            ..
        }) => "gmail",
        _ => "google",
    });
    let outlook = move || provider() == "outlook";
    let mut google_json = use_signal(String::new);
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
        let google = if provider() == "google" {
            if let AccountConfig::Gmail { google_oauth, .. } = &mut profile.account {
                *google_oauth = true;
            }
            match GoogleClient::from_fields(
                &field("google_client_path"),
                &field("google_client_id"),
                &field("google_client_secret"),
            ) {
                Ok(client) => Some(client),
                Err(e) => {
                    error.set(Some(e));
                    return;
                }
            }
        } else {
            None
        };
        let secret = field("password");
        password_version += 1;
        if provider() == "gmail" && secret.trim().is_empty() {
            error.set(Some(
                tr("请输入 Gmail 应用专用密码", "Enter a Gmail app password").into(),
            ));
            return;
        }
        downloaded.set(None);
        busy.set(true);
        error.set(None);
        spawn(async move {
            let (tx, rx) = futures_channel::oneshot::channel();
            let (counts, mut updates) = futures_channel::mpsc::unbounded();
            std::thread::spawn(move || {
                let mut progress = |count| {
                    let _ = counts.unbounded_send(count);
                };
                let result = match &google {
                    Some(client) => profile.account.connect_google_with_progress(
                        &KeyringStore,
                        &profile.dir,
                        client,
                        &mut progress,
                    ),
                    None => profile.account.connect_with_progress(
                        &KeyringStore,
                        &profile.dir,
                        secret.trim(),
                        &mut progress,
                    ),
                }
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
                Err(_) => error.set(Some(
                    tr(
                        "连接账号的后台任务意外结束",
                        "Connecting the account stopped unexpectedly",
                    )
                    .into(),
                )),
            }
        });
    };
    rsx! {
                form { onsubmit:connect,
                    fieldset { disabled:busy(),
                        legend { {tr("连接邮箱", "Connect a mailbox")} }
                        label { {tr("邮箱服务", "Provider")}
                            select { value:provider(), onchange:move |e| {provider.set(match e.value().as_str() { "gmail" => "gmail", "outlook" => "outlook", _ => "google" });error.set(None);},
                                option {value:"google",{tr("Google（邮箱和日历）","Google (mail and calendar)")} } option {value:"gmail",{tr("Gmail（应用专用密码）","Gmail (app password)")} } option {value:"outlook","Outlook / Microsoft 365"}
                            }
                        }
                        label { {tr("邮箱地址", "Email address")}
                            input { name:"address", r#type:"email", required:true, initial_value:address, oninput:move|e|address.set(e.value()) }
                        }
                        if outlook() {
                            label { {tr("微软应用客户端 ID", "Microsoft application (client) ID")}
                                input {name:"client_id",required:true, initial_value:client_id}
                            }
                            p { class:"ai-note",{tr("连接时会在系统浏览器打开微软登录页。单位账号可能需要管理员批准。", "Connecting opens the Microsoft sign-in page in your browser. Work or school accounts may need an administrator's approval.")} }
                        } else if provider() == "google" {
                            label { {tr("客户端 ID", "Client ID")}
                                input {name:"google_client_id", autocomplete:"off", spellcheck:false, placeholder:"…apps.googleusercontent.com"}
                            }
                            label { {tr("客户端密钥", "Client secret")}
                                input {key:"{password_version}", name:"google_client_secret", r#type:"password", autocomplete:"off"}
                            }
                            p { class:"ai-note", {tr("或者使用下载的 JSON 文件：", "Or use the downloaded JSON file instead:")} }
                            label { {tr("Google 桌面应用 JSON 路径", "Google Desktop app JSON path")}
                                input {key:"{google_json}", name:"google_client_path", initial_value:google_json()}
                            }
                            label { {tr("选择凭据文件", "Choose credentials file")}
                                input {name:"google_client", r#type:"file", accept:".json", onchange:move |e| {
                                    if let Some(file) = e.files().first() {
                                        google_json.set(file.path().to_string_lossy().into_owned());
                                    }
                                }}
                            }
                            p { class:"ai-note", {tr("首次连接请填写 Google Cloud 中桌面应用 OAuth 客户端的 ID 和密钥，或选择下载的 JSON；再次连接同一账号可留空。连接后可在浏览器中授权 Gmail 和日历（读取全部日历，并把邮件中的日程加入主日历）。", "For the first connection, enter the client ID and secret of your Google Cloud Desktop app OAuth client, or choose its downloaded JSON. Leave them empty to reconnect the same account. Continue in your browser to grant Gmail and calendar access (read every calendar and add events from mail to the primary calendar).")} }
                        } else {
                            label { {tr("应用专用密码", "App password")}
                                input {key:"{password_version}",name:"password",r#type:"password", required:true, autocomplete:"off"}
                            }
                            p { class:"ai-note",{tr("开启 Google 两步验证后可创建应用专用密码。部分单位账号和高级保护账号不支持此方式。", "You can create an app password once Google 2-Step Verification is on. Some work accounts and Advanced Protection accounts don't support this.")} }
                        }
                        if let Some(endpoint)=source.read().as_ref().filter(|p|p.account.address().eq_ignore_ascii_case(address().trim())).and_then(|p|match &p.account {
                            AccountConfig::Gmail{mock,..} if !outlook()=>mock.as_ref(),
                            AccountConfig::Outlook{base,..} if outlook()=>base.as_ref(),
                            _=>None
                        }) { p {class:"ai-note",{t!("使用账号文件指定的模拟服务 {endpoint}", "Using the mock service from the account file: {endpoint}")}} }
                        label { {tr("本地邮箱目录（可选）", "Local mail folder (optional)")}
                            input { name:"directory", initial_value:directory, placeholder: tr("默认使用此账号独立的数据目录", "Defaults to a separate data folder for this account") }
                        }
                        button { r#type:"submit", class:"primary", if busy() { if let Some(count) = downloaded() {{t!("本次已下载 {count} 封…", "Downloaded {count} messages…")}} else {{tr("正在连接并同步…", "Connecting and syncing…")}} } else {{tr("连接邮箱", "Connect")}} }
                    }
                    if let Some(message)=error() { p {class:"send-status error",role:"alert","{message}"} }
                }
    }
}
