# TrueCtrl for Linux phones

A native GTK4/libadwaita version of [TrueCtrl](https://github.com/VoidedKN0X/TrueCtrl), the app that
monitors and manages your [TrueNAS](https://www.truenas.com/) server (25.04 and newer), for Linux
phones (postmarketOS/Alpine, Phosh). Written in Rust against TrueNAS's JSON-RPC 2.0 WebSocket API,
with the Android app's "Ctrl Tonal" look. No Android runtime, no emulation, no web view: the
TrueNAS shell is a native terminal too.

Part of the Ctrl series by VKNXWorks.

## Install on your phone (postmarketOS / Alpine, aarch64)

Download `TrueCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the
[latest release](https://github.com/VoidedKN0X/TrueCtrl-Linux/releases/latest), then on the phone:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring vte3-gtk4
tar xzf TrueCtrl-Linux-*-aarch64-alpine.tar.gz && cd TrueCtrl-Linux-*-aarch64-alpine
sh install.sh
```

Open TrueCtrl and enter your TrueNAS address, like `192.168.1.9` or `https://nas.example.com`
(without `http://` or `https://`, TrueCtrl connects over HTTPS). Choose **API key** and enter the
username and key, or **Password** to sign in with your TrueNAS login (two-factor codes work too, but
then you need a new code each time TrueCtrl reconnects). If your TrueNAS uses the self-signed
certificate it created on install, compare the fingerprint TrueCtrl shows with your server's, then
tap **Trust**. TrueCtrl shows what your sign-in is allowed to do; tap **Continue**.

Plain `http://` works only for your own server, after a warning, and only with a password: TrueNAS
revokes an API key that's used over an unencrypted connection, so TrueCtrl never sends one over HTTP.

## Features

Everything TrueCtrl for Android does, on a Linux phone:

- **Overview** of your server, with an attention list for alerts, unhealthy or full pools, pools that
  can be upgraded, failing disks, overdue scrubs, failed or stale backups, stopped services, crashed
  apps and pending updates, a system card, live CPU, memory and network graphs, ARC size and hit
  rate, and your pools.
- **Alerts** that update live, with dismiss and restore.
- **Storage**: pools with their health, space and layout, and scrubs you can start, pause, resume and
  stop with live progress. Take a disk offline or online, replace a disk with one that isn't in use,
  and upgrade a pool to the ZFS features of your TrueNAS version (after typing its name).
- **Datasets** as a tree: space, quota, compression, encryption and more. Create child datasets with
  the TrueNAS presets, edit quotas and comments, lock and unlock encrypted datasets, and delete with a
  preview of everything that goes with it.
- **Disks** with temperatures, temperature and speed graphs, and SMART health (self-tests and
  attributes on TrueNAS 25.04).
- **Protection**: periodic snapshot, replication, cloud sync, rsync and scrub tasks with their
  schedule, last and next run, and the age of the last good backup. Run tasks now, stop a cloud
  sync, turn snapshot and scrub tasks on and off.
- **Snapshots**: browse per dataset, take, delete one or many, roll back and clone.
- **Sharing**: create, edit and delete SMB and NFS shares (dataset, name, purpose, description,
  read-only, show in the share list, guest access, allowed networks and hosts, map root / map all,
  security), turn them on and off, see who's connected over SMB, and the services behind them (start,
  stop, restart, start on boot). TrueCtrl shows when the SMB or NFS service isn't running and offers
  to start it.
- **System**: apps (start, stop, redeploy, upgrade, uninstall with or without their ix-volumes, open
  their web UI, live container logs with search and copy), **Update all apps** (pick the apps with an
  update, or take them all, and follow each upgrade one app after another), the **app catalog**
  (search, categories, app pages with version, train, links and optional icon and screenshots, and
  installing with a form built from the app's own questions, with anything unusual editable as JSON),
  jobs with live progress, TrueNAS updates, network interfaces with live traffic, the **TrueNAS
  shell** (a native terminal with an extra-keys bar), and reboot and shutdown. **Virtual machines and
  containers** (start, shut down, restart, power off), **users and groups**, **UPS** status, an
  **iSCSI** overview, the **audit log**, **boot environments** (activate, keep, delete), **cron jobs**
  (run now, on and off) and the **configuration backup** saved to a file.
- **Notifications**: background checks every 15 to 120 minutes, and TrueNAS alerts pushed within
  seconds through **your own ntfy server** (TrueCtrl can set it up on TrueNAS for you), with the
  background checks as a fallback. With notifications on, TrueCtrl keeps running in the background and
  starts when you log in.
- **Disk health warnings** (off until you turn them on): a separate background check, every 15
  minutes to once a day, of pool status, the state and read/write/checksum errors of every disk in
  your pools, SMART self-test results (TrueNAS 25.04) and TrueNAS's disk alerts. Each new problem is
  notified once, and can also be posted to a topic on your own ntfy server for your other devices.
- **ProxCtrl link**: if TrueNAS runs as a Proxmox VM, open that VM in
  [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl-Linux) straight from TrueCtrl.
- **Several servers**, signed in with an API key or a password (two-factor codes work too), with a
  list of what each sign-in is allowed to do; anything not allowed is greyed out.
- **Settings file**: export your settings (never keys, passwords or trusted certificates) to a file
  and import them again, with a list of what will change before anything does (the Android app's
  file format).
- **English, Dutch, French and German**, following the phone's language.
- **Works offline**: the last known state stays on screen, marked as out of date, when TrueNAS can't
  be reached (stored encrypted).
- **Safe by design**: read-only mode that blocks every change at the connection level,
  confirmations for anything disruptive (typing the dataset path or hostname for the most dangerous
  ones), certificate pinning, redirects never followed, API keys and passwords encrypted with a key in
  the keyring (gnome-keyring), dataset passphrases that are never saved, and the **app lock** with its
  own PIN (600,000 rounds of PBKDF2 mixed with a key in the keyring), fingerprint unlock through
  fprintd, a wait after wrong PINs that survives restarts, "lock again" timing, your saved sign-ins
  encrypted with the PIN while locked (unless background checks, push or disk health need them), and
  "Forgot PIN?".
- The **Ctrl Tonal** look of the Android app: every screen built from deep tones of one colour (soft
  light ones in light mode), cards as solid rounded blocks, the CPU load as a glowing ring, a floating
  pill tab bar that blurs what scrolls under it, and a light haptic tick from switches and tabs. **Colour from wallpaper** (on by
  default) takes the tones from your phone's accent colour instead of TrueCtrl's pink; **Reduce
  transparency** makes the tab bar solid. System, Light, Dark and Pure black themes, the system fonts,
  and a tablet layout.
- The easter egg: a pool that is exactly 42 % full tells you not to panic.

## Give TrueCtrl its own user and API key

TrueCtrl works best with its own TrueNAS user and an API key that can only do what you need. In the
TrueNAS web UI, go to **Credentials → Users → Add**, name it `truectrl`, give it no password login and
no shell, and add it to `truenas_readonly_administrators` (monitoring only), to a group with your own
privilege (monitoring and day-to-day actions), or to `builtin_administrators` (everything). Then open
the user, choose **Add API Key**, and copy the key: TrueNAS shows it once. The
[Android README](https://github.com/VoidedKN0X/TrueCtrl#give-truectrl-its-own-user-and-api-key) lists
which role each action needs.

## Push from TrueNAS through ntfy

TrueNAS has no ntfy alert type, but its **Slack** alert type posts a small JSON message to any
address, which ntfy accepts. Under **Settings › Notifications › Push from TrueNAS**, turn on **Receive
TrueNAS alerts instantly** and enter your ntfy server. TrueCtrl makes its own secret topic, listens on
it, and shows the **push address** (treat it like a password). Tap **Set up on** followed by your
server's name: TrueCtrl adds a "TrueCtrl" alert service on TrueNAS (this needs the `ALERT_WRITE`
role; without it, the page shows the steps to add it by hand). Tap **Send a test alert** to check the
whole path.

## Build

```sh
scripts/make-sysroot.sh                          # once: the phone's libraries (Alpine aarch64)
scripts/build-phone.sh --release                 # cross-build for the phone
PHONE=user@172.16.42.1 scripts/install-phone.sh  # build and install into the phone's ~/.local
scripts/make-release.sh                          # the release tarball
cargo build --no-default-features                # quick check on a computer without VTE
cargo test --no-default-features
```

For checking screens on a phone without touching your own setup: `TRUECTRL_TEST=1` runs a separate
instance (its own app id, fixed test keys, nothing in the keyring). Use it with temporary
`XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_CACHE_HOME` folders. `TRUECTRL_TEST_SERVER`,
`TRUECTRL_TAB`, `TRUECTRL_PAGE` and `TRUECTRL_SCROLL` add a test server and open a tab, a screen or a
scroll position. In builds with the `testhooks` feature, `TRUECTRL_TEST_FRAMES=<seconds>` scrolls the open tab's list for 4 s after that many seconds and prints the frame times; `CTRL_BLUR=0` turns the blur off and `CTRL_BLUR_RADIUS=<dp>` changes its radius (44 dp, as on Android).

Translations come from the Android app's strings: `python3 -I scripts/i18n.py table . <TrueCtrl>/app/src/main/res`
(with `data/i18n/manual-*.json` for the Linux-only wording).

## License

TrueCtrl is licensed under the [GNU General Public License v3.0](LICENSE). © VKNXWorks.
TrueCtrl is an independent app and isn't made by or affiliated with iXsystems or the TrueNAS project.

Not possible on Phosh: **Hide in screenshots**, **Hide in recent apps** and keeping the sign-in, PIN,
passphrase and shell screens out of screenshots (apps can't hide themselves from screenshots or the
app switcher there; the two switches are still kept in exported settings files), hiding other apps'
floating windows over confirmations (Phosh has none), the Android battery-optimisation advice (Linux
has no per-app battery limits; TrueCtrl keeps running in the background and starts at login while
notifications are on), the notification permission prompt and notification channels, hiding
notification text on the lock screen (that's Phosh's own setting), confirming "Forgot PIN?" with the
phone's screen lock (no such prompt for apps; with a fingerprint enrolled it asks for that),
Material You's full wallpaper palette (the tones are worked out from
the phone's accent colour instead), the themed (monochrome) launcher icon, and the
Android Keystore/StrongBox (secrets and keys live in the keyring instead). On Android the ntfy app
receives pushes; here TrueCtrl subscribes to your ntfy server itself.
