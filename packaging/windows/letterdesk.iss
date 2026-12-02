; Letterdesk 的 Windows 安装包（Inno Setup 6.1 及以上）。
;
; 按当前用户安装，不需要管理员权限，装在 %LOCALAPPDATA%\Programs\Letterdesk。
; 开始菜单快捷方式登记 AppUserModelID（Letterdesk.Letterdesk），通知因此显示为 Letterdesk。
; Windows 10 缺少 WebView2 运行时时下载并安装；卸载时询问是否同时删除本地数据。
;
; 自动更新（crates/desktop/src/update.rs）以 /LDUPDATE 运行安装包后立即退出程序：安装包先等它退出，
; 不重新选择任务（以免重新打开用户关掉的开机启动），装完或安装失败后运行 /LDRELAUNCH=<程序路径>
; 重新打开 Letterdesk（带 /LDHIDDEN 时只在托盘中运行）。
;
; 构建（仓库根目录）：
;   cargo build --release -p letterdesk-desktop -p letterdesk-cli
;   iscc /DAppVersion=0.1.0 packaging\windows\letterdesk.iss
; 可选：/DFileVersion=0.1.0（纯数字版本，预发布版本号需要）、/DSourceDir=…、/DOutputDir=…

#ifndef AppVersion
  #error 请用 /DAppVersion=x.y.z 指定版本
#endif
#ifndef FileVersion
  #define FileVersion AppVersion
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\target\installer"
#endif

#define AppExe "letterdesk-desktop.exe"
#define AppUserModelId "Letterdesk.Letterdesk"
; 与 crates/desktop/src/identity.rs 的 RUNNING_MUTEX 相同。
#define AppMutex "Letterdesk.Running"
; WebView2 运行时（Evergreen）在 EdgeUpdate 中的产品标识。
#define WebView2Key "Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"

[Setup]
; 不要修改 AppId：升级和卸载靠它识别同一个程序（winget 的 ProductCode 为 {AppId}_is1）。
AppId={{6279795B-95D0-421E-A8DF-DBCD5819449A}
AppName=Letterdesk
AppVersion={#AppVersion}
AppVerName=Letterdesk {#AppVersion}
AppPublisher=Letterdesk contributors
AppPublisherURL=https://github.com/bryht/email-client
AppSupportURL=https://github.com/bryht/email-client/issues
AppUpdatesURL=https://github.com/bryht/email-client/releases
AppCopyright=GPL-3.0-or-later
VersionInfoVersion={#FileVersion}
VersionInfoProductName=Letterdesk
VersionInfoDescription=Letterdesk Setup
DefaultDirName={autopf}\Letterdesk
DefaultGroupName=Letterdesk
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 22H2 及以上。
MinVersion=10.0.19045
OutputDir={#OutputDir}
OutputBaseFilename=Letterdesk-{#AppVersion}-x64-setup
SetupIconFile=..\..\crates\desktop\assets\letterdesk.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName=Letterdesk
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Letterdesk 运行时持有这个互斥量（见 crates/desktop/src/identity.rs）。安装、升级和卸载前提示用户先从托盘退出，
; 不用重启管理器关闭：关闭窗口只会缩到托盘。
AppMutex={#AppMutex}
CloseApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
english.AutoStart=Start Letterdesk in the tray when I sign in to Windows
english.NeedWebView2=Letterdesk needs the Microsoft Edge WebView2 Runtime, and Setup could not install it (%1).%n%nInstall it from https://go.microsoft.com/fwlink/p/?LinkId=2124703 and run Setup again.
english.RemoveData=是否同时删除 Letterdesk 的本地数据？%n包括邮件缓存、账号设置，以及保存在 Windows 凭据管理器中的登录凭据。自己指定的缓存目录不会删除。%n%nAlso delete Letterdesk's local data?%nThis removes the mail cache, account settings and the sign-in credentials saved in Windows Credential Manager. Cache folders you chose yourself are kept.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked; Check: not IsUpdate
Name: "autostart"; Description: "{cm:AutoStart}"; Flags: unchecked; Check: not IsUpdate

[Files]
Source: "{#SourceDir}\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\letterdesk.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Letterdesk"; Filename: "{app}\{#AppExe}"; AppUserModelID: "{#AppUserModelId}"; Comment: "Letterdesk"
Name: "{autodesktop}\Letterdesk"; Filename: "{app}\{#AppExe}"; AppUserModelID: "{#AppUserModelId}"; Tasks: desktopicon

[Registry]
; 与程序中“开机时启动”写入的值相同（crates/desktop/src/tray.rs），托盘菜单可以照常开关。
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Letterdesk"; ValueData: """{app}\{#AppExe}"" --hidden"; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,Letterdesk}"; Flags: nowait postinstall skipifsilent

[Code]
var
  Updating: Boolean;

function HasParam(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Name) = 0 then
    begin
      Result := True;
      Exit;
    end;
end;

function IsUpdate: Boolean;
begin
  Result := Updating;
end;

{ 自动更新：程序启动安装包后才退出，最多等 60 秒。InitializeSetup 在 AppMutex 检查之前运行。 }
function InitializeSetup: Boolean;
var
  Waited: Integer;
begin
  Updating := HasParam('/LDUPDATE');
  if Updating then
  begin
    Waited := 0;
    while CheckForMutexes('{#AppMutex}') and (Waited < 60000) do
    begin
      Sleep(250);
      Waited := Waited + 250;
    end;
  end;
  Result := True;
end;

{ 自动更新结束（成功或失败）后重新打开 Letterdesk。 }
procedure DeinitializeSetup;
var
  Exe, Params: String;
  ResultCode: Integer;
begin
  if not Updating then
    Exit;
  Exe := ExpandConstant('{param:LDRELAUNCH|}');
  if (Exe = '') or not FileExists(Exe) then
    Exit;
  Params := '';
  if HasParam('/LDHIDDEN') then
    Params := '--hidden';
  Exec(Exe, Params, '', SW_SHOWNORMAL, ewNoWait, ResultCode);
end;

function HasWebView2: Boolean;
var
  Version: String;
begin
  Result :=
    (RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\{#WebView2Key}', 'pv', Version) and (Version <> '') and (Version <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, 'Software\{#WebView2Key}', 'pv', Version) and (Version <> '') and (Version <> '0.0.0.0'));
end;

{ Windows 11 自带 WebView2；Windows 10 上没有时下载微软的引导程序并静默安装（静默安装时也执行）。 }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Result := '';
  if HasWebView2 then
    Exit;
  try
    DownloadTemporaryFile('https://go.microsoft.com/fwlink/p/?LinkId=2124703', 'MicrosoftEdgeWebview2Setup.exe', '', nil);
  except
    Result := FmtMessage(CustomMessage('NeedWebView2'), [GetExceptionMessage]);
    Exit;
  end;
  if not Exec(ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe'), '/silent /install', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Result := FmtMessage(CustomMessage('NeedWebView2'), [SysErrorMessage(ResultCode)])
  else if not HasWebView2 then
    Result := FmtMessage(CustomMessage('NeedWebView2'), [IntToStr(ResultCode)]);
end;

{ 删除程序文件前：取消开机启动；交互卸载时询问是否删除本地数据（静默卸载保留数据）。 }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Params: String;
  ResultCode: Integer;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  Params := '--uninstall-cleanup';
  if not UninstallSilent and
     (MsgBox(CustomMessage('RemoveData'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
    Params := Params + ' --remove-data';
  Exec(ExpandConstant('{app}\{#AppExe}'), Params, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;
