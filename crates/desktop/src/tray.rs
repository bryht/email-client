//! 托盘与开机自启（PLAN 第 3 节）：Windows 上关闭窗口后缩到托盘继续收信。托盘菜单可以打开窗口、
//! 立即同步、开关新邮件通知和开机时启动，或退出。其他平台保持关闭即退出。

/// 本平台是否使用托盘（关闭窗口时隐藏而不退出）。
pub const SUPPORTED: bool = cfg!(windows);

/// 开机自启时传入的参数：启动后只在托盘中运行。
#[cfg_attr(not(windows), allow(dead_code))]
pub const HIDDEN_FLAG: &str = "--hidden";

/// 托盘图标：深绿底色上的白色信封，32×32 RGBA。
#[cfg_attr(not(windows), allow(dead_code))]
pub fn icon_rgba() -> (Vec<u8>, u32) {
    const SIZE: i32 = 32;
    let mut pixels = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            // 圆角方块。
            let corner = |cx: i32, cy: i32| (x - cx).pow(2) + (y - cy).pow(2) > 36;
            let outside = (x < 6 && y < 6 && corner(6, 6))
                || (x > 25 && y < 6 && corner(25, 6))
                || (x < 6 && y > 25 && corner(6, 25))
                || (x > 25 && y > 25 && corner(25, 25));
            // 信封：外框与从上角到中心的两条折线。
            let in_body = (6..=25).contains(&x) && (9..=22).contains(&y);
            let border = in_body && (x == 6 || x == 25 || y == 9 || y == 22);
            let flap = in_body && y <= 16 && ((x - 6) - (y - 9) * 10 / 7).abs() <= 1
                || in_body && y <= 16 && ((25 - x) - (y - 9) * 10 / 7).abs() <= 1;
            let rgba = if outside {
                [0, 0, 0, 0]
            } else if border || flap {
                [255, 255, 255, 255]
            } else {
                [0x1f, 0x5b, 0x3f, 255]
            };
            pixels.extend_from_slice(&rgba);
        }
    }
    (pixels, SIZE as u32)
}

#[cfg(windows)]
pub mod autostart {
    //! 当前用户的“开机时启动”：注册表 `HKCU\…\Run` 中的一项，指向当前程序并带上 `--hidden`。
    use windows_registry::CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Letterdesk";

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
    use dioxus::desktop::trayicon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
    use dioxus::desktop::trayicon::{Icon, TrayIcon, TrayIconBuilder};

    pub const OPEN: &str = "open";
    pub const SYNC: &str = "sync";
    pub const NOTIFY: &str = "notify";
    pub const AUTOSTART: &str = "autostart";
    pub const QUIT: &str = "quit";

    /// 托盘图标和菜单中需要读取勾选状态的两项。图标被释放时会从托盘消失，所以一直持有。
    pub struct Tray {
        pub _icon: TrayIcon,
        pub notify: CheckMenuItem,
        pub autostart: CheckMenuItem,
    }

    pub fn build(muted: bool) -> Result<Tray, String> {
        let notify = CheckMenuItem::with_id(NOTIFY, "新邮件通知", true, !muted, None);
        let autostart = CheckMenuItem::with_id(
            AUTOSTART,
            "开机时启动",
            true,
            super::autostart::enabled(),
            None,
        );
        let menu = Menu::new();
        menu.append_items(&[
            &MenuItem::with_id(OPEN, "打开 Letterdesk", true, None),
            &MenuItem::with_id(SYNC, "立即同步", true, None),
            &PredefinedMenuItem::separator(),
            &notify,
            &autostart,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(QUIT, "退出", true, None),
        ])
        .map_err(|e| e.to_string())?;
        let (rgba, size) = super::icon_rgba();
        let icon = Icon::from_rgba(rgba, size, size).map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("Letterdesk")
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Tray {
            _icon: icon,
            notify,
            autostart,
        })
    }
}

/// 把窗口带到前台（托盘图标、托盘菜单或通知被点击时）。
pub fn show_window() {
    let window = dioxus::desktop::window();
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

/// 在根组件中创建托盘并处理它的事件。`on_sync` 在“立即同步”时调用。
#[cfg(windows)]
pub fn use_tray(enabled: bool, mut on_sync: impl FnMut() + 'static) {
    use dioxus::desktop::trayicon::{MouseButton, MouseButtonState, TrayIconEvent};
    use dioxus::desktop::{
        WindowCloseBehaviour, use_tray_icon_event_handler, use_tray_menu_event_handler,
    };
    use dioxus::prelude::*;
    use std::rc::Rc;

    let tray = use_hook(move || {
        if !enabled {
            return None;
        }
        match menu::build(crate::settings::Settings::load().mute_notifications) {
            Ok(tray) => Some(Rc::new(tray)),
            Err(e) => {
                // 没有托盘时恢复“关闭即退出”，以免窗口隐藏后无法回来。
                eprintln!("无法创建托盘图标：{e}");
                dioxus::desktop::window().set_close_behavior(WindowCloseBehaviour::WindowCloses);
                None
            }
        }
    });
    use_tray_icon_event_handler(move |event| match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick { .. } => show_window(),
        _ => {}
    });
    use_tray_menu_event_handler(move |event| {
        let Some(tray) = &tray else { return };
        match event.id().0.as_str() {
            menu::OPEN => show_window(),
            menu::SYNC => on_sync(),
            menu::NOTIFY => {
                let mut settings = crate::settings::Settings::load();
                settings.mute_notifications = !tray.notify.is_checked();
                if let Err(e) = settings.save() {
                    eprintln!("无法保存通知设置：{e}");
                    tray.notify.set_checked(!settings.mute_notifications);
                }
            }
            menu::AUTOSTART => {
                let wanted = tray.autostart.is_checked();
                if let Err(e) = autostart::set(wanted) {
                    eprintln!("无法更改开机启动：{e}");
                }
                tray.autostart.set_checked(autostart::enabled());
            }
            menu::QUIT => {
                let window = dioxus::desktop::window();
                window.set_close_behavior(WindowCloseBehaviour::WindowCloses);
                window.close();
            }
            _ => {}
        }
    });
}

#[cfg(not(windows))]
pub fn use_tray(_enabled: bool, _on_sync: impl FnMut() + 'static) {}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_is_square_rgba_with_transparent_corners() {
        let (rgba, size) = super::icon_rgba();
        assert_eq!(rgba.len(), (size * size * 4) as usize);
        assert_eq!(rgba[3], 0, "左上角透明");
        let center = ((size / 2 * size + size / 2) * 4) as usize;
        assert_eq!(rgba[center + 3], 255);
    }
}
