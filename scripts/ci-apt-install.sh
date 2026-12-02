#!/usr/bin/env bash
# CI 中安装系统软件包：scripts/ci-apt-install.sh 包名 ...
#
# 下载的 .deb 放在 $APT_CACHE（默认 ~/.apt-cache），由工作流的 actions/cache 保存和恢复，
# 版本没变时不再下载。Ubuntu 软件源偶尔很慢甚至卡住：每次尝试限时，最多三次。
set -euo pipefail

cache="${APT_CACHE:-$HOME/.apt-cache}"
mkdir -p "$cache/partial"
opts=(-o "Dir::Cache::Archives=$cache" -o Acquire::Retries=3 -o Acquire::http::Timeout=30)

for attempt in 1 2 3; do
  if sudo timeout 240 apt-get update -q "${opts[@]}" &&
     sudo timeout 360 apt-get install -y -q "${opts[@]}" "$@"; then
    # actions/cache 以普通用户打包缓存目录。
    sudo chown -R "$(id -u):$(id -g)" "$cache"
    rm -f "$cache/lock"
    exit 0
  fi
  echo "::warning::安装系统软件包失败或超时（第 $attempt 次）"
  # 安装被中断时先恢复 dpkg 状态再重试。
  sudo dpkg --configure -a || true
done
exit 1
