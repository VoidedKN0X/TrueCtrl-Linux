# TrueCtrl for Linux phones: development

Building, testing and the test hooks. What the app does and how to install it: [README.md](README.md).

## Build

```sh
scripts/make-sysroot.sh                          # once: the phone's libraries (Alpine aarch64)
scripts/build-phone.sh --release                 # cross-build for the phone
PHONE=user@172.16.42.1 scripts/install-phone.sh  # build and install into the phone's ~/.local
scripts/make-release.sh                          # the release tarball
cargo build --no-default-features                # quick check on a computer without VTE
cargo test --no-default-features
```

Translations come from the Android app's strings: `python3 -I scripts/i18n.py table . <TrueCtrl>/app/src/main/res`
(with `data/i18n/manual-*.json` for the Linux-only wording).

## Test hooks

Test and debug hooks exist only in builds with the `testhooks` cargo feature, which is off by default
and never used by `scripts/build-phone.sh --release` or `scripts/make-release.sh`:
`scripts/build-phone.sh --profile phonetest --features testhooks`, `cargo test --features testhooks`.
Release binaries contain none of them.

For checking screens on a phone without touching your own setup: `TRUECTRL_TEST=1` runs a separate
instance (its own app id, fixed test keys, nothing in the keyring). Use it with temporary
`XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_CACHE_HOME` folders. `TRUECTRL_TEST_SERVER`,
`TRUECTRL_TAB`, `TRUECTRL_PAGE` and `TRUECTRL_SCROLL` add a test server and open a tab, a screen or a
scroll position. `TRUECTRL_TEST_FRAMES=<seconds>` scrolls the open tab's list for 4 s after that many seconds and prints the frame times; `CTRL_BLUR=0` turns the blur off and `CTRL_BLUR_RADIUS=<dp>` changes its radius (44 dp, as on Android).
