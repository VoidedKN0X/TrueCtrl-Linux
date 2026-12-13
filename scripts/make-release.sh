#!/bin/sh
# Builds the phone release tarball: TrueCtrl-Linux-<version>-aarch64-alpine.tar.gz
# (truectrl, icon, desktop entry, install.sh).
set -eu
cd "$(dirname "$0")/.."
V=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
sh scripts/build-phone.sh --release
R=target/release-pkg/TrueCtrl-Linux-$V-aarch64-alpine
rm -rf "$R"; mkdir -p "$R"
cp target/aarch64-unknown-linux-musl/release/truectrl "$R/"
cp data/com.vknxworks.TrueCtrl.desktop data/icons/com.vknxworks.TrueCtrl.png LICENSE "$R/"
cat > "$R/install.sh" <<'INST'
#!/bin/sh
# Installs TrueCtrl for the current user (no root). Run on the phone:  sh install.sh
# Needs: gtk4.0 libadwaita gnome-keyring vte3-gtk4 (the terminal for consoles)
#   sudo apk add gtk4.0 libadwaita gnome-keyring vte3-gtk4
set -eu
cd "$(dirname "$0")"
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/256x256/apps
install -m 755 truectrl ~/.local/bin/
sed "s#^Exec=truectrl#Exec=$HOME/.local/bin/truectrl#" com.vknxworks.TrueCtrl.desktop > ~/.local/share/applications/com.vknxworks.TrueCtrl.desktop
install -m 644 com.vknxworks.TrueCtrl.png ~/.local/share/icons/hicolor/256x256/apps/
pkill -x truectrl 2>/dev/null || true
gtk4-update-icon-cache -q -t -f ~/.local/share/icons/hicolor 2>/dev/null || true
update-desktop-database -q ~/.local/share/applications 2>/dev/null || true
for m in x-scheme-handler/truectrl; do xdg-mime default com.vknxworks.TrueCtrl.desktop $m 2>/dev/null || true; done
echo "TrueCtrl installed. Open it from the app grid."
INST
chmod +x "$R/install.sh"
tar -czf "$R.tar.gz" -C target/release-pkg "$(basename "$R")"
sha256sum "$R.tar.gz" | sed 's# .*/#  #' > "$R.tar.gz.sha256"
echo "$R.tar.gz"
