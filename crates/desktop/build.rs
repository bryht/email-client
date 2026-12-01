//! Windows：把图标和版本信息嵌入 letterdesk-desktop.exe（资源管理器、任务栏和 SmartScreen 显示）。

fn main() {
    println!("cargo:rerun-if-changed=assets/letterdesk.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("assets/letterdesk.ico")
        .set("ProductName", "Letterdesk")
        .set("FileDescription", "Letterdesk")
        .set("CompanyName", "Letterdesk contributors")
        .set("LegalCopyright", "GPL-3.0-or-later")
        .set("OriginalFilename", "letterdesk-desktop.exe")
        .set("ProductVersion", &version)
        .set("FileVersion", &version);
    if let Err(e) = resource.compile() {
        panic!("无法嵌入 Windows 资源（需要 Windows SDK 的 rc.exe）：{e}");
    }
}
