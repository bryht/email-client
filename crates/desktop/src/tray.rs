//! 托盘与开机自启（PLAN 第 3 节）：Windows 上关闭窗口后缩到托盘继续收信。托盘菜单可以打开窗口、
//! 立即同步、开关新邮件通知、开机时启动和自动更新，安装下载好的更新，或退出（退出时安装下载好的
//! 更新，见 `update`）。其他平台保持关闭即退出。

/// 本平台是否使用托盘（关闭窗口时隐藏而不退出）。
pub const SUPPORTED: bool = cfg!(windows);

/// 开机自启时传入的参数：启动后只在托盘中运行。
#[cfg_attr(not(windows), allow(dead_code))]
pub const HIDDEN_FLAG: &str = "--hidden";

#[cfg(windows)]
pub mod autostart {
    //! 当前用户的“开机时启动”：注册表 `HKCU\…\Run` 中的一项，指向当前程序并带上 `--hidden`。
    use windows_registry::CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Parley";
    /// 改名前（Letterdesk）登记的项名。安装包升级时把它改为 `NAME`，关闭开机启动时一并删除。
    const LEGACY_NAME: &str = "Letterdesk";

    fn command() -> std::io::Result<String> {
        Ok(format!(
            "\"{}\" {}",
            std::env::current_exe()?.display(),
            super::HIDDEN_FLAG
        ))
    }

    /// 已登记且指向当前这份程序。
    pub fn enabled() -> bool {
        let Ok(expected) = command() else {
            return false;
        };
        CURRENT_USER
            .open(RUN)
            .and_then(|key| key.get_string(NAME))
            .is_ok_and(|value| value.eq_ignore_ascii_case(&expected))
    }

    pub fn set(on: bool) -> Result<(), String> {
        let key = CURRENT_USER.create(RUN).map_err(|e| e.to_string())?;
        if key.get_type(LEGACY_NAME).is_ok() {
            key.remove_value(LEGACY_NAME).map_err(|e| e.to_string())?;
        }
        if on {
            let command = command().map_err(|e| e.to_string())?;
            key.set_string(NAME, command).map_err(|e| e.to_string())
        } else if key.get_type(NAME).is_ok() {
            key.remove_value(NAME).map_err(|e| e.to_string())
        } else {
            // 本来就没有登记。
            Ok(())
        }
    }
}

#[cfg(windows)]
mod menu {
    use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    pub const OPEN: &str = "open";
    pub const SYNC: &str = "sync";
    pub const NOTIFY: &str = "notify";
    pub const AUTOSTART: &str = "autostart";
    pub const AUTO_UPDATE: &str = "auto-update";
    pub const UPDATE: &str = "update";
    pub const CHECK_UPDATE: &str = "check-update";
    pub const QUIT: &str = "quit";

    /// 托盘图标和菜单中需要读取或更改状态的几项。图标被释放时会从托盘消失，所以一直持有。
    pub struct Tray {
        pub _icon: TrayIcon,
        pub open: MenuItem,
        pub sync: MenuItem,
        pub check_update: MenuItem,
        pub quit: MenuItem,
        pub notify: CheckMenuItem,
        pub autostart: CheckMenuItem,
        pub auto_update: CheckMenuItem,
        /// 平时显示当前版本（不可点）；下载好更新后变成“重启并更新到 x.y.z”。
        pub update: MenuItem,
    }

    impl Tray {
        /// 按界面语言（以及下载好的更新）设置各项文字。
        pub fn set_labels(&self, ready: Option<&crate::update::Ready>) {
            use crate::lang::tr;
            use mail_core::APP_NAME;
            self.open
                .set_text(mail_core::t!("打开 {APP_NAME}", "Open {APP_NAME}"));
            self.sync.set_text(tr("立即同步", "Sync now"));
            self.notify
                .set_text(tr("新邮件通知", "New mail notifications"));
            self.autostart
                .set_text(tr("开机时启动", "Start when I sign in"));
            self.auto_update
                .set_text(tr("自动更新", "Update automatically"));
            self.check_update
                .set_text(tr("检查更新", "Check for updates"));
            self.quit.set_text(tr("退出", "Quit"));
            match ready {
                Some(ready) => {
                    self.update.set_text(mail_core::t!(
                        "重启并更新到 {}",
                        "Restart and update to {}",
                        ready.version
                    ));
                    self.update.set_enabled(true);
                }
                None => self
                    .update
                    .set_text(format!("{APP_NAME} {}", crate::update::current())),
            }
        }
    }

    pub fn build(settings: &crate::settings::Settings) -> Result<Tray, String> {
        // 文字由 `Tray::set_labels` 按界面语言设置。
        let notify = CheckMenuItem::with_id(NOTIFY, "", true, !settings.mute_notifications, None);
        let autostart =
            CheckMenuItem::with_id(AUTOSTART, "", true, super::autostart::enabled(), None);
        let auto_update =
            CheckMenuItem::with_id(AUTO_UPDATE, "", true, !settings.no_auto_update, None);
        let update = MenuItem::with_id(UPDATE, "", false, None);
        let open = MenuItem::with_id(OPEN, "", true, None);
        let sync = MenuItem::with_id(SYNC, "", true, None);
        let check_update = MenuItem::with_id(CHECK_UPDATE, "", true, None);
        let quit = MenuItem::with_id(QUIT, "", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &open,
            &sync,
            &PredefinedMenuItem::separator(),
            &notify,
            &autostart,
        ])
        .map_err(|e| e.to_string())?;
        // 开发时直接运行的程序不能自动更新，不显示这两项。
        if crate::update::available() {
            menu.append_items(&[
                &auto_update,
                &PredefinedMenuItem::separator(),
                &update,
                &check_update,
            ])
            .map_err(|e| e.to_string())?;
        }
        menu.append_items(&[&PredefinedMenuItem::separator(), &quit])
            .map_err(|e| e.to_string())?;
        let size = 32;
        let rgba = crate::icon::rgba(size);
        let icon = Icon::from_rgba(rgba, size, size).map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(mail_core::APP_NAME)
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;
        let tray = Tray {
            _icon: icon,
            open,
            sync,
            check_update,
            quit,
            notify,
            autostart,
            auto_update,
            update,
        };
        tray.set_labels(None);
        Ok(tray)
    }
}

#[cfg(all(windows, not(feature = "webview")))]
mod native_close {
    use dioxus_native::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use dioxus_native::winit::window::Window;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SW_HIDE, SW_SHOW, ShowWindow, WM_CLOSE, WM_NCDESTROY,
    };

    pub struct CloseToTray(HWND);

    fn hwnd(window: &dyn Window) -> Result<HWND, String> {
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let RawWindowHandle::Win32(window) = handle.as_raw() else {
            return Err("Missing Win32 window handle".into());
        };
        Ok(window.hwnd.get() as HWND)
    }

    pub(crate) fn restore_visibility(window: &dyn Window) {
        // WM_CLOSE 在 winit 之前被截获，winit 内部的可见标志可能仍为真。
        if window.is_visible() == Some(false)
            && let Ok(hwnd) = hwnd(window)
        {
            // 此调用在主窗口线程运行，HWND 来自仍被应用持有的 winit 窗口。
            unsafe { ShowWindow(hwnd, SW_SHOW) };
        }
    }

    impl CloseToTray {
        pub fn install(window: &dyn Window) -> Result<Self, String> {
            let hwnd = hwnd(window)?;
            // 托盘和窗口都在 winit 的界面线程创建。回调只保存 HWND，无 Rust 指针跨越系统边界。
            if unsafe { SetWindowSubclass(hwnd, Some(window_proc), 1, 0) } == 0 {
                return Err("Cannot install the close-to-tray handler".into());
            }
            Ok(Self(hwnd))
        }
    }

    impl Drop for CloseToTray {
        fn drop(&mut self) {
            // 用同一个回调和标识移除本次注册。窗口已销毁时，系统已移除该注册。
            unsafe { RemoveWindowSubclass(self.0, Some(window_proc), 1) };
        }
    }

    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        subclass: usize,
        _data: usize,
    ) -> LRESULT {
        if message == WM_CLOSE {
            // 在 winit 生成 CloseRequested 前隐藏主窗口，让窗口继续接收托盘和单实例事件。
            unsafe { ShowWindow(window, SW_HIDE) };
            return 0;
        }
        if message == WM_NCDESTROY {
            unsafe { RemoveWindowSubclass(window, Some(window_proc), subclass) };
        }
        unsafe { DefSubclassProc(window, message, wparam, lparam) }
    }
}

#[cfg(all(windows, not(feature = "webview")))]
pub(crate) use native_close::restore_visibility;

/// 在根组件中创建托盘并处理它的事件。`on_sync` 在“立即同步”时调用；`update` 是下载好的更新。
#[cfg(windows)]
pub fn use_tray(
    enabled: bool,
    start_hidden: bool,
    mut on_sync: impl FnMut() + 'static,
    update: dioxus::prelude::ReadSignal<Option<crate::update::Ready>>,
) {
    use crate::platform::{quit, show_window};
    #[cfg(feature = "webview")]
    use dioxus::desktop::{
        WindowCloseBehaviour, use_muda_event_handler, use_tray_icon_event_handler,
        use_tray_menu_event_handler,
    };
    use dioxus::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use tray_icon::menu::MenuEvent;
    use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};

    struct ActiveTray {
        menu: menu::Tray,
        #[cfg(not(feature = "webview"))]
        _close: native_close::CloseToTray,
    }

    #[cfg(not(feature = "webview"))]
    let window = dioxus_native::use_window();
    #[cfg(feature = "webview")]
    let _ = start_hidden;

    let tray = use_hook(move || {
        if !enabled {
            return None;
        }
        let open = || {
            let menu = menu::build(&crate::settings::Settings::load())?;
            #[cfg(not(feature = "webview"))]
            let close = native_close::CloseToTray::install(window.as_ref())?;
            // Blitz 初始化时需把窗口记为可见，之后才能从托盘恢复绘制。
            #[cfg(not(feature = "webview"))]
            if start_hidden {
                window.set_visible(false);
            }
            Ok::<_, String>(ActiveTray {
                menu,
                #[cfg(not(feature = "webview"))]
                _close: close,
            })
        };
        match open() {
            Ok(tray) => Some(Rc::new(tray)),
            Err(e) => {
                // 没有托盘时恢复“关闭即退出”，以免窗口隐藏后无法回来。
                eprintln!(
                    "{}",
                    mail_core::t!("无法创建托盘图标：{e}", "Cannot create the tray icon: {e}")
                );
                #[cfg(feature = "webview")]
                {
                    dioxus::desktop::window()
                        .set_close_behavior(WindowCloseBehaviour::WindowCloses);
                    show_window();
                }
                None
            }
        }
    });
    let shown = tray.clone();
    // 下载好更新或更改界面语言时更新菜单文字。
    use_effect(move || {
        let ready = update.read();
        crate::lang::subscribe();
        if let Some(tray) = &shown {
            tray.menu.set_labels(ready.as_ref());
        }
    });
    let on_icon = |event: &TrayIconEvent| match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick { .. } => show_window(),
        _ => {}
    };
    let on_menu = Rc::new(RefCell::new(move |event: &MenuEvent| {
        let Some(tray) = &tray else { return };
        let tray = &tray.menu;
        match event.id().0.as_str() {
            menu::OPEN => show_window(),
            menu::SYNC => on_sync(),
            menu::NOTIFY => {
                let mut settings = crate::settings::Settings::load();
                settings.mute_notifications = !tray.notify.is_checked();
                if let Err(e) = settings.save() {
                    eprintln!(
                        "{}",
                        mail_core::t!(
                            "无法保存通知设置：{e}",
                            "Cannot save the notification setting: {e}"
                        )
                    );
                    tray.notify.set_checked(!settings.mute_notifications);
                }
            }
            menu::AUTOSTART => {
                let wanted = tray.autostart.is_checked();
                if let Err(e) = autostart::set(wanted) {
                    eprintln!(
                        "{}",
                        mail_core::t!(
                            "无法更改开机启动：{e}",
                            "Cannot change start at sign-in: {e}"
                        )
                    );
                }
                tray.autostart.set_checked(autostart::enabled());
            }
            menu::AUTO_UPDATE => {
                let mut settings = crate::settings::Settings::load();
                settings.no_auto_update = !tray.auto_update.is_checked();
                if let Err(e) = settings.save() {
                    eprintln!(
                        "{}",
                        mail_core::t!(
                            "无法保存自动更新设置：{e}",
                            "Cannot save the automatic update setting: {e}"
                        )
                    );
                    tray.auto_update.set_checked(!settings.no_auto_update);
                }
            }
            menu::UPDATE => {
                if let Some(ready) = update.peek().clone()
                    && let Err(e) = crate::update::restart_now(&ready, crate::update::How::Restart)
                {
                    eprintln!("{e}");
                }
            }
            menu::CHECK_UPDATE => crate::update::check_now(),
            menu::QUIT => {
                let _ = tray._icon.set_visible(false);
                crate::update::install_on_quit();
                quit();
            }
            _ => {}
        }
    }));
    #[cfg(feature = "webview")]
    {
        // 两种菜单共享 muda 的全局处理函数。Dioxus 会把托盘点击通过其中一种回调送来。
        use_tray_icon_event_handler(on_icon);
        let menubar = on_menu.clone();
        use_muda_event_handler(move |event| (menubar.borrow_mut())(event));
        use_tray_menu_event_handler(move |event| (on_menu.borrow_mut())(event));
    }
    #[cfg(not(feature = "webview"))]
    {
        use futures_channel::mpsc::unbounded;
        use futures_util::StreamExt;

        enum TrayEvent {
            Icon(TrayIconEvent),
            Menu(MenuEvent),
        }
        let pending = use_hook(|| {
            let (send, receive) = unbounded();
            let menu = send.clone();
            MenuEvent::set_event_handler(Some(move |event| {
                let _ = menu.unbounded_send(TrayEvent::Menu(event));
            }));
            TrayIconEvent::set_event_handler(Some(move |event| {
                let _ = send.unbounded_send(TrayEvent::Icon(event));
            }));
            Rc::new(RefCell::new(Some(receive)))
        });
        use_future(move || {
            let on_menu = on_menu.clone();
            let events = pending.borrow_mut().take();
            async move {
                let Some(mut events) = events else { return };
                while let Some(event) = events.next().await {
                    match event {
                        TrayEvent::Icon(event) => on_icon(&event),
                        TrayEvent::Menu(event) => (on_menu.borrow_mut())(&event),
                    }
                }
            }
        });
    }
}

#[cfg(not(windows))]
pub fn use_tray(
    _enabled: bool,
    _start_hidden: bool,
    _on_sync: impl FnMut() + 'static,
    _update: dioxus::prelude::ReadSignal<Option<crate::update::Ready>>,
) {
}
