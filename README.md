# TrueCtrl for Linux phones

[![Tests](https://github.com/VoidedKN0X/TrueCtrl-Linux/actions/workflows/ci.yml/badge.svg?branch=main&event=push)](https://github.com/VoidedKN0X/TrueCtrl-Linux/actions/workflows/ci.yml) [![Latest release](https://img.shields.io/github/v/release/VoidedKN0X/TrueCtrl-Linux?label=release)](https://github.com/VoidedKN0X/TrueCtrl-Linux/releases/latest) [![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue)](LICENSE)

A native GTK4/libadwaita version of [TrueCtrl](https://github.com/VoidedKN0X/TrueCtrl), the app that
monitors and manages your [TrueNAS](https://www.truenas.com/) server (25.04 and newer), for Linux
phones (postmarketOS/Alpine, Phosh). Written in Rust against TrueNAS's JSON-RPC 2.0 WebSocket API,
with the Android app's "Ctrl Tonal" look. No Android runtime, no emulation, no web view: the
TrueNAS shell is a native terminal too.

Part of the Ctrl series by VKNXWorks.

## Screenshots

<p><img src="data/screenshots/1-storage.png" width="200" alt="Pools and their health"> <img src="data/screenshots/2-system.png" width="200" alt="The server, apps, alerts and jobs"> <img src="data/screenshots/3-settings.png" width="200" alt="Settings"></p>

## Features

Everything TrueCtrl for Android does, on a Linux phone:

- **Overview** of your server, with an attention list for alerts, unhealthy or full pools, pools that
  can be upgraded, failing disks, overdue scrubs, failed or stale backups, stopped services, crashed
  apps, certificates that expire within 30 days and pending updates, a system card, live CPU, memory
  and network graphs, ARC size and hit rate, and your pools.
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
- **System**: apps (start, stop, redeploy, upgrade, **change their settings**, **go back to the version
  before an upgrade**, uninstall with or without their ix-volumes, open their web UI, live container logs with search and copy), **Update all apps** (pick the apps with an
  update, or take them all, and follow each upgrade one app after another), the **app catalog**
  (search, categories, app pages with version, train, links and optional icon and screenshots, and
  installing with a form built from the app's own questions, with anything unusual editable as JSON),
  jobs with live progress, TrueNAS updates, network interfaces with live traffic, the **TrueNAS
  shell** (a native terminal with an extra-keys bar), and reboot and shutdown. **Virtual machines and
  containers** (start, shut down, restart, power off), **users and groups** (look, add a user
  or a group, change a user: password, SMB access, locked, home folder, SSH keys, groups), **UPS** status, an
  **iSCSI** overview, the **audit log**, **boot environments** (activate, keep, delete), **cron jobs**
  (run now, on and off) and the **configuration backup** saved to a file.
- **Notifications**: background checks every 15 to 120 minutes, and TrueNAS alerts pushed within
  seconds through **your own ntfy server** (TrueCtrl can set it up on TrueNAS for you), with the
  background checks as a fallback. With notifications on, TrueCtrl keeps running in the background and starts when you log in. With [NtfyCtrl](https://github.com/VoidedKN0X/NtfyCtrl-Linux) installed and switched on, TrueCtrl doesn't keep running for this: NtfyCtrl's small service wakes it for each push or check.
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
  "Forgot PIN?", which asks for the phone's own password and erases everything TrueCtrl keeps here, the lock last.
- The **Ctrl Tonal** look of the Android app: every screen built from deep tones of one colour (soft
  light ones in light mode), cards as solid rounded blocks, the CPU load as a glowing ring, a floating
  pill tab bar that blurs what scrolls under it. **Colour from wallpaper** (on by
  default) takes the tones from your phone's accent colour instead of TrueCtrl's pink; **Reduce
  transparency** makes the tab bar solid. System, Light, Dark and Pure black themes, the system fonts,
  and a tablet layout.
- **Short vibrations** when you switch tabs, flip a switch or type your PIN; a firmer one when you hold
  a snapshot and after a wrong PIN. They follow the phone's own feedback setting (feedbackd): on silent
  nothing vibrates. The app has no switch of its own for them.
- The easter egg: a pool that is exactly 42 % full tells you not to panic.

## Install on your phone (postmarketOS / Alpine, aarch64)

**With apk (recommended).** Add the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk) to the phone once (three commands, in its README), then:

```sh
sudo apk add truectrl
```

It installs in `/usr` with everything it needs, and updates with the rest of the system (`sudo apk upgrade`, or GNOME Software's updates).

**Or by hand, from a release:**

Download `TrueCtrl-Linux-<version>-aarch64-alpine.tar.gz` from the
[latest release](https://github.com/VoidedKN0X/TrueCtrl-Linux/releases/latest), then on the phone:

```sh
sudo apk add gtk4.0 libadwaita gnome-keyring vte3-gtk4
tar xzf TrueCtrl-Linux-*-aarch64-alpine.tar.gz && cd TrueCtrl-Linux-*-aarch64-alpine
sh install.sh
```

Open TrueCtrl and enter your TrueNAS address, like `192.168.0.10` or `https://nas.example.com`
(without `http://` or `https://`, TrueCtrl connects over HTTPS). Choose **API key** and enter the
username and key, or **Password** to sign in with your TrueNAS login (two-factor codes work too, but
then you need a new code each time TrueCtrl reconnects). If your TrueNAS uses the self-signed
certificate it created on install, compare the fingerprint TrueCtrl shows with your server's, then
tap **Trust**. TrueCtrl shows what your sign-in is allowed to do; tap **Continue**.

Plain `http://` works only for your own server, after a warning, and only with a password: TrueNAS
revokes an API key that's used over an unencrypted connection, so TrueCtrl never sends one over HTTP.

## Built by GitHub

**Built by GitHub, not on a personal computer.** Releases are built by [GitHub Actions](.github/workflows/ci.yml)
from the code in this repository, natively on aarch64 in Alpine edge, after the tests pass; the job that
builds has no secrets and the job that publishes runs none of the app's code.

**Check a download.** Compare `sha256sum TrueCtrl-Linux-<version>-aarch64-alpine.tar.gz` with the SHA-256 in
the release notes, and check where it was built with the [GitHub CLI](https://cli.github.com/):
`gh attestation verify TrueCtrl-Linux-<version>-aarch64-alpine.tar.gz -R VoidedKN0X/TrueCtrl-Linux --signer-workflow VoidedKN0X/ctrl-apk/.github/workflows/app-release.yml`
(the release workflow is shared by all Ctrl apps and lives in the Ctrl apk repository).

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

## Privacy

TrueCtrl only talks to the TrueNAS servers you add (and, if you turn on push or posting to ntfy, your
own ntfy server). A catalog app's icon and screenshots come from the catalog's own servers, only when
you tap **Show icon and screenshots**. No analytics, no crash reports, no third parties. API keys and
passwords are kept encrypted, with a key in the phone's keyring; the app lock can seal them with your PIN. **Run in the
background** (Settings › Notifications) decides whether TrueCtrl keeps running after you close it: off,
nothing of TrueCtrl runs or starts at login.

## Security

Found a security problem? Please don't open a public issue: [report it privately](https://github.com/VoidedKN0X/TrueCtrl-Linux/security/advisories/new). [SECURITY.md](SECURITY.md) says what counts, which versions get fixes and how releases are built and protected.

## Not possible on Phosh

**Hide in screenshots**, **Hide in recent apps** and keeping the sign-in, PIN,
passphrase and shell screens out of screenshots (apps can't hide themselves from screenshots or the
app switcher there; the two switches are still kept in exported settings files), hiding other apps'
floating windows over confirmations (Phosh has none), the Android battery-optimisation advice (Linux
has no per-app battery limits; TrueCtrl keeps running in the background and starts at login while
notifications are on), the notification permission prompt and notification channels, hiding
notification text on the lock screen (that's Phosh's own setting),
Material You's full wallpaper palette (the tones are worked out from
the phone's accent colour instead), the themed (monochrome) launcher icon, and the
Android Keystore (secrets and keys live in the keyring instead). On Android the ntfy app
receives pushes; here TrueCtrl subscribes to your ntfy server itself.

## Development

Building from source and testing: [DEVELOPMENT.md](DEVELOPMENT.md).

## Support the project

TrueCtrl is free and open source. If it's useful to you, you can support development on [GitHub Sponsors](https://github.com/sponsors/VoidedKN0X). Bugs and ideas are welcome in the [issue tracker](https://github.com/VoidedKN0X/TrueCtrl-Linux/issues). Starring the repo helps too.

## The Ctrl series

Native apps for self-hosted services and everyday tools, all with the same design. Most of them exist for Android and for Linux phones (postmarketOS / Phosh). The Android apps install from their Releases page or the [CtrlF-Droid](https://github.com/VoidedKN0X/CtrlF-Droid) F-Droid repo, the Linux apps with apk from the [Ctrl apk repository](https://github.com/VoidedKN0X/ctrl-apk).

| App | What it's for | Android | Linux |
| --- | --- | --- | --- |
| AdCtrl | Control your AdGuard Home DNS server | [AdCtrl](https://github.com/VoidedKN0X/AdCtrl) | [AdCtrl-Linux](https://github.com/VoidedKN0X/AdCtrl-Linux) |
| ArrCtrl | Radarr, Sonarr, Prowlarr, Bazarr, qBittorrent, autobrr and Cleanuparr in one app | [ArrCtrl](https://github.com/VoidedKN0X/ArrCtrl) | [ArrCtrl-Linux](https://github.com/VoidedKN0X/ArrCtrl-Linux) |
| AskCtrl | Chat with Claude, OpenAI and your own AI servers, with your own keys | [AskCtrl](https://github.com/VoidedKN0X/AskCtrl) | [AskCtrl-Linux](https://github.com/VoidedKN0X/AskCtrl-Linux) |
| AuthCtrl | Offline two-factor authenticator with an encrypted vault | [AuthCtrl](https://github.com/VoidedKN0X/AuthCtrl) | [AuthCtrl-Linux](https://github.com/VoidedKN0X/AuthCtrl-Linux) |
| BeamCtrl | TV remote for phones with an IR blaster | [BeamCtrl](https://github.com/VoidedKN0X/BeamCtrl) | – |
| BinCtrl | Waste collection calendar for Belgium, with reminders | [BinCtrl](https://github.com/VoidedKN0X/BinCtrl) | [BinCtrl-Linux](https://github.com/VoidedKN0X/BinCtrl-Linux) |
| CallCtrl | Phone app: dialer, call history and in-call screen | [CallCtrl](https://github.com/VoidedKN0X/CallCtrl) | – |
| CameraCtrl | Private camera with RAW (DNG) on every lens | [CameraCtrl](https://github.com/VoidedKN0X/CameraCtrl) | [CameraCtrl-Linux](https://github.com/VoidedKN0X/CameraCtrl-Linux) |
| ChatCtrl | Matrix chat client for matrix.org and self-hosted Synapse | [ChatCtrl](https://github.com/VoidedKN0X/ChatCtrl) | [ChatCtrl-Linux](https://github.com/VoidedKN0X/ChatCtrl-Linux) |
| ClockCtrl | Alarms, timers, stopwatch and world clock | [ClockCtrl](https://github.com/VoidedKN0X/ClockCtrl) | [ClockCtrl-Linux](https://github.com/VoidedKN0X/ClockCtrl-Linux) |
| ContactCtrl | Contacts: browse, edit, import and export | [ContactCtrl](https://github.com/VoidedKN0X/ContactCtrl) | – |
| CordCtrl | Unofficial, native Discord client | [CordCtrl](https://github.com/VoidedKN0X/CordCtrl) | [CordCtrl-Linux](https://github.com/VoidedKN0X/CordCtrl-Linux) |
| CraftyCtrl | Manage Minecraft servers on Crafty Controller | [CraftyCtrl](https://github.com/VoidedKN0X/CraftyCtrl) | [CraftyCtrl-Linux](https://github.com/VoidedKN0X/CraftyCtrl-Linux) |
| DateCtrl | Calendar for the calendars on your phone and your accounts | [DateCtrl](https://github.com/VoidedKN0X/DateCtrl) | [DateCtrl-Linux](https://github.com/VoidedKN0X/DateCtrl-Linux) |
| DiagCtrl | Offline phone tests and reports | [DiagCtrl](https://github.com/VoidedKN0X/DiagCtrl) | – |
| DocCtrl | Private, offline viewer for PDFs, e-books and comics | [DocCtrl](https://github.com/VoidedKN0X/DocCtrl) | [DocCtrl-Linux](https://github.com/VoidedKN0X/DocCtrl-Linux) |
| FilesCtrl | File manager with NFS, SMB, SFTP, FTP and WebDAV | [FilesCtrl](https://github.com/VoidedKN0X/FilesCtrl) | [FilesCtrl-Linux](https://github.com/VoidedKN0X/FilesCtrl-Linux) |
| FluxCtrl | Native Fluxer chat client with voice and video calls | [FluxCtrl](https://github.com/VoidedKN0X/FluxCtrl) | [FluxCtrl-Linux](https://github.com/VoidedKN0X/FluxCtrl-Linux) |
| FrigateCtrl | Watch and review your Frigate NVR cameras | [FrigateCtrl](https://github.com/VoidedKN0X/FrigateCtrl) | [FrigateCtrl-Linux](https://github.com/VoidedKN0X/FrigateCtrl-Linux) |
| GalleryCtrl | Private, offline gallery with an encrypted vault | [GalleryCtrl](https://github.com/VoidedKN0X/GalleryCtrl) | [GalleryCtrl-Linux](https://github.com/VoidedKN0X/GalleryCtrl-Linux) |
| HomeCtrl | Native app for your Home Assistant | [HomeCtrl](https://github.com/VoidedKN0X/HomeCtrl) | [HomeCtrl-Linux](https://github.com/VoidedKN0X/HomeCtrl-Linux) |
| ImmichCtrl | Photos and backup for your Immich server | [ImmichCtrl](https://github.com/VoidedKN0X/ImmichCtrl) | [ImmichCtrl-Linux](https://github.com/VoidedKN0X/ImmichCtrl-Linux) |
| JellyCtrl | Movies, shows, music and Live TV from Jellyfin | [JellyCtrl](https://github.com/VoidedKN0X/JellyCtrl) | [JellyCtrl-Linux](https://github.com/VoidedKN0X/JellyCtrl-Linux) |
| LijnCtrl | Live De Lijn bus and tram departures | [LijnCtrl](https://github.com/VoidedKN0X/LijnCtrl) | [LijnCtrl-Linux](https://github.com/VoidedKN0X/LijnCtrl-Linux) |
| LinkCtrl | Connect your phone and computer (KDE Connect) | [LinkCtrl](https://github.com/VoidedKN0X/LinkCtrl) | [LinkCtrl-Linux](https://github.com/VoidedKN0X/LinkCtrl-Linux) |
| LumenCtrl | Private, offline photo and video editor | [LumenCtrl](https://github.com/VoidedKN0X/LumenCtrl) | [LumenCtrl-Linux](https://github.com/VoidedKN0X/LumenCtrl-Linux) |
| MailCtrl | Email for Gmail and Proton Mail | [MailCtrl](https://github.com/VoidedKN0X/MailCtrl) | [MailCtrl-Linux](https://github.com/VoidedKN0X/MailCtrl-Linux) |
| MapsCtrl | Private, offline maps and navigation | [MapsCtrl](https://github.com/VoidedKN0X/MapsCtrl) | [MapsCtrl-Linux](https://github.com/VoidedKN0X/MapsCtrl-Linux) |
| MemoCtrl | Notes on your Memos server | [MemoCtrl](https://github.com/VoidedKN0X/MemoCtrl) | [MemoCtrl-Linux](https://github.com/VoidedKN0X/MemoCtrl-Linux) |
| NaviCtrl | Music player for Navidrome servers | [NaviCtrl](https://github.com/VoidedKN0X/NaviCtrl) | [NaviCtrl-Linux](https://github.com/VoidedKN0X/NaviCtrl-Linux) |
| NtfyCtrl | Shared ntfy push service for the Ctrl apps, with topics and history | – | [NtfyCtrl-Linux](https://github.com/VoidedKN0X/NtfyCtrl-Linux) |
| PaperCtrl | Scan and browse documents on Paperless-ngx | [PaperCtrl](https://github.com/VoidedKN0X/PaperCtrl) | [PaperCtrl-Linux](https://github.com/VoidedKN0X/PaperCtrl-Linux) |
| PrintCtrl | Bambu Lab printers through Bambuddy, and Spoolman spools | [PrintCtrl](https://github.com/VoidedKN0X/PrintCtrl) | [PrintCtrl-Linux](https://github.com/VoidedKN0X/PrintCtrl-Linux) |
| ProxCtrl | Manage your Proxmox VE server | [ProxCtrl](https://github.com/VoidedKN0X/ProxCtrl) | [ProxCtrl-Linux](https://github.com/VoidedKN0X/ProxCtrl-Linux) |
| RecorderCtrl | Private, offline voice recorder | [RecorderCtrl](https://github.com/VoidedKN0X/RecorderCtrl) | [RecorderCtrl-Linux](https://github.com/VoidedKN0X/RecorderCtrl-Linux) |
| ReelCtrl | Video and music player for the files on your phone and network streams | [ReelCtrl](https://github.com/VoidedKN0X/ReelCtrl) | [ReelCtrl-Linux](https://github.com/VoidedKN0X/ReelCtrl-Linux) |
| RideCtrl | Offline maintenance, fuel and mod log for your vehicles | [RideCtrl](https://github.com/VoidedKN0X/RideCtrl) | [RideCtrl-Linux](https://github.com/VoidedKN0X/RideCtrl-Linux) |
| SeerrCtrl | Request movies and shows on Seerr / Jellyseerr | [SeerrCtrl](https://github.com/VoidedKN0X/SeerrCtrl) | [SeerrCtrl-Linux](https://github.com/VoidedKN0X/SeerrCtrl-Linux) |
| SendCtrl | Send files and text to nearby devices with LocalSend | [SendCtrl](https://github.com/VoidedKN0X/SendCtrl) | [SendCtrl-Linux](https://github.com/VoidedKN0X/SendCtrl-Linux) |
| ShutterCtrl | Remote control and photo transfer for Canon cameras | [ShutterCtrl](https://github.com/VoidedKN0X/ShutterCtrl) | – |
| SkyCtrl | Weather, air quality, pollen and warnings for your places | [SkyCtrl](https://github.com/VoidedKN0X/SkyCtrl) | [SkyCtrl-Linux](https://github.com/VoidedKN0X/SkyCtrl-Linux) |
| SoundCtrl | JBL headphones and speakers, without the account | [SoundCtrl](https://github.com/VoidedKN0X/SoundCtrl) | – |
| SumCtrl | Offline calculator, unit converter and work tools | [SumCtrl](https://github.com/VoidedKN0X/SumCtrl) | [SumCtrl-Linux](https://github.com/VoidedKN0X/SumCtrl-Linux) |
| SynapseCtrl | Administer your Matrix Synapse server | [SynapseCtrl](https://github.com/VoidedKN0X/SynapseCtrl) | [SynapseCtrl-Linux](https://github.com/VoidedKN0X/SynapseCtrl-Linux) |
| TalkCtrl | Cardo intercom settings, radio and updates | [TalkCtrl](https://github.com/VoidedKN0X/TalkCtrl) | – |
| TapoCtrl | Tapo plugs, bulbs and cameras on your home network | [TapoCtrl](https://github.com/VoidedKN0X/TapoCtrl) | [TapoCtrl-Linux](https://github.com/VoidedKN0X/TapoCtrl-Linux) |
| TextCtrl | Private SMS and MMS messaging | [TextCtrl](https://github.com/VoidedKN0X/TextCtrl) | – |
| **TrueCtrl** (this app) | Monitor and manage your TrueNAS server | [TrueCtrl](https://github.com/VoidedKN0X/TrueCtrl) | [TrueCtrl-Linux](https://github.com/VoidedKN0X/TrueCtrl-Linux) |
| TubeCtrl | YouTube without ads, with SponsorBlock, Return YouTube Dislike and DeArrow | [TubeCtrl](https://github.com/VoidedKN0X/TubeCtrl) | [TubeCtrl-Linux](https://github.com/VoidedKN0X/TubeCtrl-Linux) |
| VaultCtrl | Bitwarden and Vaultwarden password manager | [VaultCtrl](https://github.com/VoidedKN0X/VaultCtrl) | [VaultCtrl-Linux](https://github.com/VoidedKN0X/VaultCtrl-Linux) |
| WakeCtrl | Keep the screen awake, per app or while charging | [WakeCtrl](https://github.com/VoidedKN0X/WakeCtrl) | – |
| WrtCtrl | Manage your OpenWrt router | [WrtCtrl](https://github.com/VoidedKN0X/WrtCtrl) | [WrtCtrl-Linux](https://github.com/VoidedKN0X/WrtCtrl-Linux) |

## License

TrueCtrl is licensed under the [GNU General Public License v3.0](LICENSE). © VKNXWorks.
TrueCtrl is an independent app and isn't made by or affiliated with iXsystems or the TrueNAS project.
