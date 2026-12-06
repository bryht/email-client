//! “设置 › 邮箱账号”：上方是已连接的账号，下方的“添加邮箱账号”按步骤进行：
//! 先选服务商，再只填写这个服务商需要的内容；不常用的选项收在“高级选项”里。
//! 显示哪些邮箱在邮件栏顶部的切换器中选择；这里可以给每个账号起简称、选颜色。

use crate::account_view::AccountDot;
use crate::accounts::{Accounts, PALETTE, Profile, color_indexes};
use crate::icons::{Glyph, Icon};
use crate::lang::tr;
use dioxus::prelude::*;
use futures_channel::oneshot;
use mail_sync::account::{AccountConfig, GoogleClient, LoginMode};
use mail_sync::calendar::{CalendarChoice, load_cache, load_choice, save_choice};
use mail_sync::credentials::KeyringStore;

/// 添加账号时可选的服务商。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    /// Google OAuth：邮件和日历。
    Google,
    Outlook,
    /// Gmail 应用专用密码：只有邮件。不再出现在添加账号的选项里，
    /// 只用于已保存的账号和命令行 `--account` 指定的账号。
    GmailPassword,
}

impl Provider {
    /// 添加账号时列出的服务商。
    const ALL: [Provider; 2] = [Provider::Google, Provider::Outlook];

    fn of(account: &AccountConfig) -> Self {
        match account {
            AccountConfig::Outlook { .. } => Provider::Outlook,
            AccountConfig::Gmail {
                google_oauth: false,
                ..
            } => Provider::GmailPassword,
            AccountConfig::Gmail { .. } => Provider::Google,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Provider::Google => tr("Google（邮箱和日历）", "Google (mail and calendar)"),
            Provider::Outlook => "Outlook / Microsoft 365",
            Provider::GmailPassword => tr("Gmail（应用专用密码）", "Gmail (app password)"),
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Provider::Google => tr(
                "Gmail 和 Google Workspace，同时显示 Google 日历。需要你自己的 Google Cloud OAuth 客户端，在浏览器中授权。",
                "Gmail and Google Workspace, with Google Calendar. Uses your own Google Cloud OAuth client; you sign in through your browser.",
            ),
            Provider::Outlook => tr(
                "Outlook.com、Hotmail、Live 以及工作或学校账号。在浏览器中登录即可。",
                "Outlook.com, Hotmail, Live, and work or school accounts. Just sign in through your browser.",
            ),
            Provider::GmailPassword => tr(
                "只收发邮件。使用 Google 账号中生成的应用专用密码，需要先开启两步验证。",
                "Mail only. Uses an app password from your Google Account, which needs 2-Step Verification.",
            ),
        }
    }

    /// 选项卡片左侧的标记（不使用服务商的商标图案）。
    fn badge(self) -> Element {
        match self {
            Provider::Google => {
                rsx! { span { class: "choice-badge google", aria_hidden: "true", "G" } }
            }
            Provider::Outlook => {
                rsx! { span { class: "choice-badge outlook", aria_hidden: "true", "O" } }
            }
            Provider::GmailPassword => {
                rsx! { span { class: "choice-badge gmail", aria_hidden: "true", Glyph { icon: Icon::Key } } }
            }
        }
    }

    fn is_google(self) -> bool {
        self != Provider::Outlook
    }

    /// 由常见的个人邮箱域名猜服务商；猜不出（例如自己的域名）时为空。
    fn guess(address: &str) -> Option<Self> {
        let domain = address.trim().rsplit_once('@')?.1.to_ascii_lowercase();
        let first = domain.split('.').next().unwrap_or_default();
        if matches!(domain.as_str(), "gmail.com" | "googlemail.com") {
            Some(Provider::Google)
        } else if matches!(
            first,
            "outlook" | "hotmail" | "live" | "msn" | "windowslive"
        ) && domain.contains('.')
        {
            Some(Provider::Outlook)
        } else {
            None
        }
    }
}

/// 账号列表与添加流程之间的切换。
#[derive(Clone, PartialEq, Debug)]
enum View {
    List,
    Add {
        /// 重新连接的账号，或命令行 `--account` 指定、尚未保存的账号。
        source: Option<Box<Profile>>,
        reconnect: bool,
    },
}

#[component]
pub fn AccountPanel(
    accounts: Accounts,
    suggested: Option<Profile>,
    /// 正在连接账号；设置窗口据此禁止关闭和切换设置项。
    busy: Signal<bool>,
    on_selected: EventHandler<Accounts>,
) -> Element {
    let empty = accounts.profiles.is_empty();
    let mut view = use_signal(|| match (&suggested, empty) {
        (Some(_), _) | (None, true) => View::Add {
            source: suggested.clone().map(Box::new),
            reconnect: false,
        },
        _ => View::List,
    });
    let mut error = use_signal(|| None::<String>);
    // 正在确认是否断开的账号。
    let mut disconnecting = use_signal(|| None::<String>);

    if let View::Add { source, reconnect } = view() {
        return rsx! {
            AddFlow { source: source.map(|p| *p), reconnect, can_cancel: !empty, busy, error, on_selected,
                on_cancel: move |_| { error.set(None); view.set(View::List); } }
        };
    }
    let colors = color_indexes(&accounts.profiles);
    let several = accounts.profiles.len() > 1;
    rsx! {
        p { class: "ai-note settings-intro", {tr(
            "已连接的邮箱会定时同步。可以设置每个账号的签名和别名，或在登录失效时重新连接。",
            "Connected mailboxes sync in the background. Set a signature and aliases for each one, or reconnect when its sign-in expires.",
        )} }
        if several {
            p { class: "ai-note", {tr(
                "多个邮箱的邮件合并显示，用颜色和简称标出来源。在邮件栏顶部的邮箱切换器中选择显示哪些邮箱。",
                "Mail from all your mailboxes is shown together, marked with each one's color and name. Choose which mailboxes to show with the switcher at the top of the mail list.",
            )} }
        }
        div { class: "settings-cards",
            for (profile, color) in accounts.profiles.clone().into_iter().zip(colors) {
                div { class: "settings-card", key: "{profile.key()}",
                    div { class: "card-main",
                        // 有多个账号时头像用账号颜色，与邮件列表中的色点一致。
                        span { class: "card-avatar", aria_hidden: "true",
                            style: if several { format!("background:{};color:#fff", PALETTE[color].0) } else { String::new() },
                            {profile.account.address().chars().next().unwrap_or('?').to_uppercase().to_string()} }
                        span { class: "card-text",
                            strong {
                                if !profile.name.is_empty() { "{profile.name} · " }
                                "{profile.account.address()}"
                            }
                            small { "{Provider::of(&profile.account).name()}" }
                        }
                    }
                    div { class: "card-actions",
                        if several {
                            ProfileLook { profile: profile.clone(), color, others: accounts.profiles.clone(), busy, on_selected, error }
                        }
                        ProfileSetting { profile: profile.clone(), aliases: false, busy, on_selected, error }
                        ProfileSetting { profile: profile.clone(), aliases: true, busy, on_selected, error }
                        if has_calendar(&profile.account) {
                            ProfileCalendars { profile: profile.clone(), busy }
                        }
                        button { class: "link-button", disabled: busy(),
                            aria_label: t!("重新连接 {}", "Reconnect {}", profile.account.address()),
                            onclick: {
                                let p = profile.clone();
                                move |_| {
                                    error.set(None);
                                    view.set(View::Add { source: Some(Box::new(p.clone())), reconnect: true });
                                }
                            }, {tr("重新连接", "Reconnect")} }
                        button { class: "link-button disconnect-trigger", disabled: busy(),
                            aria_label: t!("断开 {} 的连接", "Disconnect {}", profile.account.address()),
                            onclick: {
                                let key = profile.key();
                                move |_| disconnecting.set(Some(key.clone()))
                            }, {tr("断开连接", "Disconnect")} }
                    }
                    if disconnecting().as_ref() == Some(&profile.key()) {
                        DisconnectConfirm { profile: profile.clone(), busy, on_selected,
                            on_cancel: move |_| disconnecting.set(None) }
                    }
                }
            }
            button { class: "add-card", disabled: busy(), onclick: move |_| {
                    error.set(None);
                    view.set(View::Add { source: None, reconnect: false });
                },
                Glyph { icon: Icon::Plus }
                {tr("添加邮箱账号", "Add mail account")}
            }
        }
        if let Some(message) = error() { p { class: "send-status error", role: "alert", "{message}" } }
    }
}

/// 添加或重新连接账号：第一步选服务商，第二步填写该服务商需要的内容。
#[component]
fn AddFlow(
    source: Option<Profile>,
    reconnect: bool,
    /// 已有账号时可以返回账号列表。
    can_cancel: bool,
    busy: Signal<bool>,
    error: Signal<Option<String>>,
    on_selected: EventHandler<Accounts>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut provider = use_signal(|| source.as_ref().map(|p| Provider::of(&p.account)));
    let address = use_signal(|| {
        source
            .as_ref()
            .map(|p| p.account.address().to_owned())
            .unwrap_or_default()
    });
    let mut error = error;
    let title = match (reconnect, provider()) {
        (true, _) => t!("重新连接 {}", "Reconnect {}", address.peek()),
        (false, None) => tr("添加邮箱账号", "Add mail account").to_owned(),
        (false, Some(p)) => t!("连接 {}", "Connect {}", p.name()),
    };
    let can_go_back = provider().is_some() || can_cancel;
    rsx! {
        div { class: "flow",
            div { class: "flow-head",
                if can_go_back {
                    button { class: "ghost small icon-button", r#type: "button", disabled: busy(),
                        aria_label: tr("返回", "Back"),
                        onclick: move |_| {
                            error.set(None);
                            if provider().is_some() { provider.set(None) } else { on_cancel.call(()) }
                        },
                        Glyph { icon: Icon::Back }
                    }
                }
                h4 { "{title}" }
            }
            match provider() {
                None => rsx! {
                    p { class: "ai-note", {tr("选择你的邮箱服务：", "Choose your email provider:")} }
                    div { class: "choice-list",
                        for p in Provider::ALL {
                            button { class: "choice-card", r#type: "button", key: "{p:?}",
                                aria_label: p.name(), aria_describedby: "provider-{p:?}",
                                onclick: move |_| { error.set(None); provider.set(Some(p)); },
                                {p.badge()}
                                span { class: "choice-text",
                                    strong { "{p.name()}" }
                                    span { id: "provider-{p:?}", "{p.summary()}" }
                                }
                            }
                        }
                    }
                },
                Some(p) => rsx! {
                    AccountForm { key: "{p:?}", provider: p, source: source.clone(), address, busy, error, on_selected,
                        on_provider: move |p| { error.set(None); provider.set(Some(p)); },
                        on_cancel: can_cancel.then_some(on_cancel) }
                },
            }
        }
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

/// 能读写日历的账号：Outlook 和用 Google 登录的 Gmail。
fn has_calendar(account: &AccountConfig) -> bool {
    matches!(
        account,
        AccountConfig::Outlook { .. }
            | AccountConfig::Gmail {
                google_oauth: true,
                ..
            }
    )
}

/// 一个账号下的日历：读取或刷新列表（同时同步日程），以及选择同步哪些日历。
/// 列表来自日历缓存；不同步的日历不显示，也不能在其中新建日程。
#[component]
fn ProfileCalendars(profile: Profile, busy: Signal<bool>) -> Element {
    let address = profile.account.address().to_owned();
    let dir = profile.dir.clone();
    let load = {
        let (dir, address) = (dir.clone(), address.clone());
        move || {
            let list = load_cache(&dir, &address)
                .ok()
                .flatten()
                .map(|c| c.calendars)
                .unwrap_or_default();
            (list, load_choice(&dir, &address).hidden)
        }
    };
    let mut state = use_signal(load.clone());
    let mut working = use_signal(|| false);
    let mut message = use_signal(|| None::<(bool, String)>);
    // 在后台向服务器读取日历列表和日程，完成后重新读取缓存。用户点了按钮，登录失效时可以打开浏览器登录。
    let sync = use_callback({
        let (profile, load) = (profile.clone(), load.clone());
        move |_: ()| {
            working.set(true);
            message.set(None);
            let profile = profile.clone();
            let load = load.clone();
            spawn(async move {
                let (tx, rx) = oneshot::channel();
                std::thread::spawn(move || {
                    let credentials = KeyringStore::for_desktop_account(true);
                    let result = profile
                        .account
                        .connection(credentials, LoginMode::Interactive)
                        .and_then(|mut c| c.sync_calendar(&profile.dir))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(result);
                });
                let result = rx.await.unwrap_or_else(|_| {
                    Err(tr(
                        "读取日历时出错",
                        "Something went wrong reading the calendars",
                    )
                    .into())
                });
                working.set(false);
                state.set(load());
                *crate::calendar::CHOICE_REVISION.write() += 1;
                match result {
                    Ok(_) => {}
                    Err(e) => message.set(Some((
                        true,
                        t!("读取日历失败：{e}", "Could not read the calendars: {e}"),
                    ))),
                }
            });
        }
    });
    let toggle = {
        let (dir, address) = (dir.clone(), address.clone());
        move |id: String, on: bool| {
            let mut hidden = state.peek().1.clone();
            hidden.retain(|h| *h != id);
            if !on {
                hidden.push(id);
            }
            let choice = CalendarChoice {
                account: address.clone(),
                hidden: hidden.clone(),
            };
            match save_choice(&dir, &choice) {
                Ok(()) => {
                    state.write().1 = hidden;
                    *crate::calendar::CHOICE_REVISION.write() += 1;
                    // 新勾选的日历还没有日程：立即同步一次。
                    if on {
                        sync.call(());
                    }
                }
                Err(e) => message.set(Some((
                    true,
                    t!(
                        "保存日历选择失败：{e}",
                        "Could not save the calendar choice: {e}"
                    ),
                ))),
            }
        }
    };
    let (list, hidden) = state();
    let disabled = busy() || working();
    let shown = list.iter().filter(|c| !hidden.contains(&c.id)).count();
    rsx! {
        details { class: "calendar-choice",
            summary { aria_label: t!("选择 {address} 同步的日历", "Choose calendars to sync for {address}"),
                {tr("日历", "Calendars")}
                if !list.is_empty() { " ({shown}/{list.len()})" }
            }
            div { class: "calendar-choice-body",
                if list.is_empty() {
                    p { class: "ai-note", {tr(
                        "还没有读取这个账号的日历列表。",
                        "This account's calendar list hasn't been read yet.",
                    )} }
                } else {
                    p { class: "ai-note", {tr(
                        "勾选的日历会同步并显示在日历中，也可以在其中新建日程。",
                        "Checked calendars sync and show in Calendar, and you can add events to them.",
                    )} }
                    fieldset { class: "calendar-checks", disabled,
                        legend { class: "visually-hidden", {t!("{address} 的日历", "Calendars of {address}")} }
                        for info in list.iter().cloned() {
                            label { key: "{info.id}", class: "calendar-check",
                                input { r#type: "checkbox", checked: !hidden.contains(&info.id),
                                    onchange: {
                                        let id = info.id.clone();
                                        let mut toggle = toggle.clone();
                                        move |event: FormEvent| toggle(id.clone(), event.checked())
                                    } }
                                span { class: "calendar-swatch", aria_hidden: "true",
                                    style: if info.color.is_empty() { String::new() } else { format!("background:{}", info.color) } }
                                span { class: "calendar-check-name", "{info.name}" }
                                if info.primary { small { {tr("主日历", "Main")} } }
                                if !info.writable { small { {tr("只读", "Read-only")} } }
                            }
                        }
                    }
                }
                div { class: "calendar-choice-actions",
                    button { r#type: "button", class: "ghost small", disabled,
                        onclick: move |_| sync.call(()),
                        if working() { {tr("正在读取…", "Reading…")} }
                        else if list.is_empty() { {tr("读取日历列表", "Read calendar list")} }
                        else { {tr("刷新日历列表", "Refresh calendar list")} }
                    }
                }
                if let Some((is_error, text)) = message() {
                    p { class: if is_error { "send-status error" } else { "send-status" }, role: "status", "{text}" }
                }
            }
        }
    }
}

/// Google OAuth 客户端：操作步骤，以及“ID 和密钥”或“JSON 文件”两种填写方式。
#[component]
fn GoogleClientFields(
    google_input: Signal<GoogleInput>,
    google_json: Signal<String>,
    password_version: Signal<u64>,
) -> Element {
    let mut google_input = google_input;
    let mut google_json = google_json;
    rsx! {
        ol { class: "setup-steps",
            li {
                {tr(
                    "在 Google Cloud 中启用 Gmail API 和 Google Calendar API，并创建“桌面应用”类型的 OAuth 客户端。",
                    "In Google Cloud, turn on the Gmail API and Google Calendar API, and create an OAuth client of type “Desktop app”.",
                )}
                " "
                button { class: "link-button", r#type: "button", onclick: move |_| crate::links::open_external(GOOGLE_CONSOLE),
                    {tr("打开 Google Cloud 控制台", "Open Google Cloud Console")} }
            }
            li { {tr("填写客户端 ID 和密钥，或选择下载的 JSON 文件。", "Enter its client ID and secret, or choose the JSON file you downloaded.")} }
            li { {tr("点“连接”，在浏览器中授予 Gmail 和日历权限（读取全部日历，并把邮件中的日程加入主日历）。", "Select Connect, then grant Gmail and calendar access in your browser (read every calendar and add events from mail to the primary calendar).")} }
        }
        div { class: "segmented", role: "radiogroup", aria_label: tr("客户端信息", "Client details"),
            for (mode, text) in [(GoogleInput::Manual, tr("填写 ID 和密钥", "Enter ID and secret")), (GoogleInput::File, tr("使用 JSON 文件", "Use JSON file"))] {
                button { key: "{mode:?}", r#type: "button", role: "radio",
                    class: if google_input() == mode { "active" } else { "" },
                    aria_checked: if google_input() == mode { "true" } else { "false" },
                    onclick: move |_| google_input.set(mode),
                    "{text}" }
            }
        }
        if google_input() == GoogleInput::Manual {
            label { {tr("客户端 ID", "Client ID")}
                input { name: "google_client_id", autocomplete: "off", spellcheck: false, placeholder: "…apps.googleusercontent.com" }
            }
            label { {tr("客户端密钥", "Client secret")}
                input { key: "{password_version}", name: "google_client_secret", r#type: "password", autocomplete: "off" }
            }
        } else {
            label { {tr("下载的客户端 JSON 文件", "Downloaded client JSON file")}
                input { name: "google_client", r#type: "file", accept: ".json", onchange: move |e| {
                    if let Some(file) = e.files().first() {
                        google_json.set(file.path().to_string_lossy().into_owned());
                    }
                } }
            }
            label { {tr("或粘贴文件路径", "Or paste its path")}
                input { key: "{google_json}", name: "google_client_path", spellcheck: false,
                    placeholder: "client_secret_….json", initial_value: google_json() }
            }
        }
    }
}

/// Google OAuth 客户端的两种填写方式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GoogleInput {
    Manual,
    File,
}

const GOOGLE_CONSOLE: &str = "https://console.cloud.google.com/apis/credentials";
const GOOGLE_APP_PASSWORDS: &str = "https://myaccount.google.com/apppasswords";

#[component]
fn AccountForm(
    provider: Provider,
    source: Option<Profile>,
    /// 邮箱地址；切换服务商时保留已填写的内容。
    address: Signal<String>,
    mut busy: Signal<bool>,
    mut error: Signal<Option<String>>,
    on_selected: EventHandler<Accounts>,
    /// 地址看起来属于另一个服务商时，用户可以一键改选。
    on_provider: EventHandler<Provider>,
    on_cancel: Option<EventHandler<()>>,
) -> Element {
    let source = use_signal(|| source);
    let mut address = address;
    let google_input = use_signal(|| GoogleInput::Manual);
    let google_json = use_signal(String::new);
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
    // 用过自己的应用 ID 或自己的邮箱目录时，默认展开“高级选项”。
    let advanced_open = use_hook(|| {
        source.peek().as_ref().is_some_and(|p| !p.has_default_dir())
            || client_id != mail_sync::oauth::DEFAULT_OUTLOOK_CLIENT_ID
    });
    // 重新连接同一个 Google 账号时可以沿用保存的客户端。
    let same_source = source
        .read()
        .as_ref()
        .filter(|p| p.account.address().eq_ignore_ascii_case(address().trim()))
        .cloned();
    let saved_google_client = matches!(
        same_source.as_ref().map(|p| &p.account),
        Some(AccountConfig::Gmail {
            google_oauth: true,
            ..
        })
    ) && provider == Provider::Google;
    let mock_endpoint = same_source.as_ref().and_then(|p| match &p.account {
        AccountConfig::Gmail { mock, .. } if provider.is_google() => mock.clone(),
        AccountConfig::Outlook { base, .. } if provider == Provider::Outlook => base.clone(),
        _ => None,
    });
    let hint = Provider::guess(&address()).filter(|g| g.is_google() != provider.is_google());

    let connect = move |event: FormEvent| {
        event.prevent_default();
        if busy() {
            return;
        }
        let field = |name| match event.get_first(name) {
            Some(FormValue::Text(value)) => value,
            _ => String::new(),
        };
        let outlook = provider == Provider::Outlook;
        let mut profile = match Profile::form(
            outlook,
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
        let google = if provider == Provider::Google {
            if let AccountConfig::Gmail { google_oauth, .. } = &mut profile.account {
                *google_oauth = true;
            }
            match GoogleClient::from_fields(
                &field("google_client_path"),
                &field("google_client_id"),
                &field("google_client_secret"),
            ) {
                Ok(GoogleClient::Saved) if !saved_google_client => {
                    error.set(Some(
                        match google_input() {
                            GoogleInput::Manual => tr(
                                "请填写 OAuth 客户端的 ID 和密钥",
                                "Enter the OAuth client ID and secret",
                            ),
                            GoogleInput::File => tr(
                                "请选择下载的客户端 JSON 文件",
                                "Choose the downloaded client JSON file",
                            ),
                        }
                        .into(),
                    ));
                    return;
                }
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
        if provider == Provider::GmailPassword && secret.trim().is_empty() {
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

    let status = match (busy(), downloaded()) {
        (false, _) => None,
        (true, Some(count)) => Some(t!(
            "已连接，正在下载邮件：本次已下载 {count} 封…",
            "Connected. Downloading mail: {count} messages so far…"
        )),
        (true, None) if provider == Provider::GmailPassword => {
            Some(tr("正在连接…", "Connecting…").to_owned())
        }
        (true, None) => Some(
            tr(
                "请在浏览器中完成登录和授权，完成后回到这里。",
                "Finish signing in and granting access in your browser, then come back here.",
            )
            .to_owned(),
        ),
    };

    rsx! {
        form { class: "flow-form", onsubmit: connect,
            fieldset { disabled: busy(),
                legend { class: "visually-hidden", "{provider.name()}" }
                label { {tr("邮箱地址", "Email address")}
                    input { name: "address", r#type: "email", required: true, autofocus: true,
                        autocomplete: "email", spellcheck: false, placeholder: "name@example.com",
                        initial_value: address.peek().clone(), oninput: move |e| address.set(e.value()) }
                }
                if let Some(other) = hint {
                    p { class: "flow-hint",
                        {match other {
                            Provider::Outlook => tr("这看起来是微软的邮箱地址。", "This looks like a Microsoft address."),
                            _ => tr("这看起来是 Gmail 地址。", "This looks like a Gmail address."),
                        }}
                        " "
                        button { class: "link-button", r#type: "button", onclick: move |_| on_provider.call(other),
                            {t!("改用 {}", "Use {} instead", other.name())} }
                    }
                }
                match provider {
                    Provider::Outlook => rsx! {
                        p { class: "ai-note", {tr(
                            "点“连接”后会在系统浏览器打开微软登录页。单位或学校账号可能需要管理员批准。",
                            "After you select Connect, the Microsoft sign-in page opens in your browser. Work or school accounts may need an administrator's approval.",
                        )} }
                    },
                    Provider::Google => rsx! {
                        if saved_google_client {
                            p { class: "ai-note", {tr(
                                "已保存这个账号的 OAuth 客户端，直接点“连接”即可。",
                                "This account's OAuth client is saved, so you can just select Connect.",
                            )} }
                            details { class: "advanced inline",
                                summary { {tr("换用别的 OAuth 客户端", "Use a different OAuth client")} }
                                GoogleClientFields { google_input, google_json, password_version }
                            }
                        } else {
                            GoogleClientFields { google_input, google_json, password_version }
                        }
                    },
                    Provider::GmailPassword => rsx! {
                        label { {tr("应用专用密码", "App password")}
                            input { key: "{password_version}", name: "password", r#type: "password", required: true,
                                autocomplete: "off" }
                        }
                        p { class: "ai-note",
                            {tr(
                                "开启 Google 两步验证后可创建应用专用密码。部分单位账号和高级保护账号不支持此方式。",
                                "You can create an app password once Google 2-Step Verification is on. Some work accounts and Advanced Protection accounts don't support this.",
                            )}
                            " "
                            button { class: "link-button", r#type: "button", onclick: move |_| crate::links::open_external(GOOGLE_APP_PASSWORDS),
                                {tr("创建应用专用密码", "Create an app password")} }
                        }
                    },
                }
                details { class: "advanced", open: advanced_open,
                    summary { {tr("高级选项", "Advanced options")} }
                    if provider == Provider::Outlook {
                        label { {tr("微软应用（客户端）ID", "Microsoft application (client) ID")}
                            input { name: "client_id", spellcheck: false, initial_value: client_id.clone() }
                        }
                        p { class: "ai-note", {tr("已预填 Parley 的应用 ID。使用自己的应用注册时可以改成自己的 ID。", "Parley's application ID is filled in. Change it only if you use your own app registration.")} }
                    }
                    label { {tr("本地邮箱目录", "Local mail folder")}
                        input { name: "directory", spellcheck: false, initial_value: directory.clone(),
                            placeholder: tr("留空时使用此账号独立的数据目录", "Leave empty for a separate data folder for this account") }
                    }
                    if let Some(endpoint) = mock_endpoint {
                        p { class: "ai-note", {t!("使用账号文件指定的模拟服务 {endpoint}", "Using the mock service from the account file: {endpoint}")} }
                    }
                }
                div { class: "flow-actions",
                    if let Some(text) = status {
                        p { class: "flow-status", role: "status", span { class: "spinner", aria_hidden: "true" } "{text}" }
                    }
                    if let Some(cancel) = on_cancel {
                        button { r#type: "button", class: "ghost", onclick: move |_| cancel.call(()), {tr("取消", "Cancel")} }
                    }
                    button { r#type: "submit", class: "primary",
                        if busy() { {tr("正在连接…", "Connecting…")} } else { {tr("连接", "Connect")} } }
                }
            }
            if let Some(message) = error() { p { class: "send-status error", role: "alert", "{message}" } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Provider;

    #[test]
    fn guesses_provider_from_common_domains() {
        assert_eq!(Provider::guess("a@gmail.com"), Some(Provider::Google));
        assert_eq!(
            Provider::guess(" A@GoogleMail.com "),
            Some(Provider::Google)
        );
        assert_eq!(Provider::guess("a@hotmail.co.uk"), Some(Provider::Outlook));
        assert_eq!(Provider::guess("a@outlook.com"), Some(Provider::Outlook));
        assert_eq!(Provider::guess("a@live.cn"), Some(Provider::Outlook));
        assert_eq!(Provider::guess("a@example.com"), None);
        assert_eq!(Provider::guess("a@livemail"), None);
        assert_eq!(Provider::guess("gmail.com"), None);
    }
}
