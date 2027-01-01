#!/bin/sh
# si 一键安装脚本：自动识别系统/架构，测速选择 GitHub 镜像，安装最新版 si 到 ~/.local/bin。
set -eu

REPO="ArchiveKey/si-agent"
INSTALL_DIR="${SI_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${SI_VERSION:-latest}"

say() { printf '%s\n' "$*"; }

os=$(uname -s | tr '[:upper:]' '[:lower:]')
arch=$(uname -m)
case "$arch" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *) say "不支持的架构: $arch"; exit 1 ;;
esac
case "$os" in
  linux|darwin) ;;
  *) say "不支持的系统: $os（支持 Linux / macOS）"; exit 1 ;;
esac

asset="si-$os-$arch"
if [ "$VERSION" = "latest" ]; then
  url="https://github.com/$REPO/releases/latest/download/$asset"
else
  url="https://github.com/$REPO/releases/download/$VERSION/$asset"
fi

say "⚡ 检测到 $os/$arch，正在测速选择镜像…"
best=""
best_t=""
for p in "" "https://gh-proxy.com/" "https://ghfast.top/" "https://ghproxy.net/"; do
  label="${p:-直连}"
  out=$(curl -sL -r 0-1023 -o /dev/null --connect-timeout 3 --max-time 8 -w '%{http_code} %{time_total}' "${p}${url}" 2>/dev/null || true)
  code=$(printf '%s' "$out" | awk '{print $1}')
  t=$(printf '%s' "$out" | awk '{print $2}')
  case "$code" in
    2*|3*)
      say "  $label ${t}s"
      if [ -z "$best_t" ] || awk -v a="$t" -v b="$best_t" 'BEGIN { exit !(a < b) }'; then
        best="$p"
        best_t="$t"
      fi
      ;;
    *)
      say "  $label 不可用"
      ;;
  esac
done

if [ -z "$best_t" ]; then
  say "所有镜像均不可用，请检查网络后重试"
  exit 1
fi

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
say "正在通过 ${best:-直连} 下载: ${best}${url}"
curl -fL --retry 2 --connect-timeout 10 -o "$tmp" "${best}${url}"
mkdir -p "$INSTALL_DIR"
chmod +x "$tmp"
mv -f "$tmp" "$INSTALL_DIR/si"
trap - EXIT

say "已安装到 $INSTALL_DIR/si"
"$INSTALL_DIR/si" --version || true
case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) say "提示: $INSTALL_DIR 不在 PATH 中，请执行: export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac
