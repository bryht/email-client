# 用一个版本的安装包信息填写 winget 清单模板，输出到 OutDir\manifests\l\Letterdesk\Letterdesk\<版本>。
# 发布流程（.github/workflows/release.yml、winget.yml）调用；也可在本机检查：
#   pwsh packaging/winget/render.ps1 -Version 0.1.0 -InstallerUrl https://… -InstallerSha256 <SHA256> -OutDir target/winget
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$InstallerUrl,
    [Parameter(Mandatory)][string]$InstallerSha256,
    [Parameter(Mandatory)][string]$OutDir
)
$ErrorActionPreference = 'Stop'
if ($InstallerSha256 -notmatch '^[0-9A-Fa-f]{64}$') { throw "InstallerSha256 不是 SHA256：$InstallerSha256" }
$releaseUrl = "https://github.com/bryht/email-client/releases/tag/v$Version"
$target = Join-Path $OutDir "manifests/l/Letterdesk/Letterdesk/$Version"
New-Item -ItemType Directory -Force $target | Out-Null
Get-ChildItem (Join-Path $PSScriptRoot '*.yaml') | ForEach-Object {
    $text = (Get-Content -Raw -Encoding utf8 $_.FullName).
        Replace('{{VERSION}}', $Version).
        Replace('{{INSTALLER_URL}}', $InstallerUrl).
        Replace('{{INSTALLER_SHA256}}', $InstallerSha256.ToUpperInvariant()).
        Replace('{{RELEASE_URL}}', $releaseUrl)
    if ($text -match '\{\{[A-Z_]+\}\}') { throw "$($_.Name) 还有未填写的占位符" }
    # winget-pkgs 要求 UTF-8（不带 BOM）。
    [System.IO.File]::WriteAllText((Join-Path $target $_.Name), $text, [System.Text.UTF8Encoding]::new($false))
}
Write-Output $target
