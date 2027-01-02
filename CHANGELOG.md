# Changelog

What changed in each release of TrueCtrl for Linux, newest first. Every release on the [Releases page](https://github.com/VoidedKN0X/TrueCtrl-Linux/releases) has the same notes, with the download and its SHA-256.

This file follows the release list in the app's AppStream metadata (`data/com.vknxworks.TrueCtrl.metainfo.xml`), which is what GNOME Software shows.

## v1.0.34 (2027-01-02)

**Fixed**

- With the phone on its side and the keyboard open there is only a low strip left for the app. The field you type in now stays in sight there in more cases, also with very large text
- A newer library for the connection with the phone's keyring, where the app keeps its keys

Tested on a PC with the phone's system and a made-up server: a snapshot and a user made, a task run, the settings saved to a file; 400 starts with and without a PIN. On a Fairphone 6: the update from 1.0.33 with a PIN, a wrong and the right PIN, five starts while locked. Not tried: a real TrueNAS server.

## v1.0.33 (2027-01-01)

**Adding and changing a user**
- A field that stops the user from being saved is now marked: the name, the e-mail address, the password needed for SMB shares, the home folder and the public keys. Before, only "Add user" or "Save" was grey, with a hint further away

Seen on a PC with the phone's system, with a made-up server: a wrong key marked and the mark gone once it was deleted, a name in use and a wrong e-mail address, in English and in German with twice the text size; 18 pages in German and French on a screen of 360 points; 400 starts. On a Fairphone 6: the update from the version before with a PIN, a wrong and the right PIN, and five locked starts. Not seen on the phone itself: this page

## v1.0.32 (2027-01-01)

**Only one connection for push notifications.** When you turn push off or enter another ntfy address, the connection to the old address is closed at once. Before, it could stay open until TrueCtrl was ended.

**Settings saved for the first time are always kept.** Rarely, a file that was read at the very moment it was first saved counted as unreadable until the next start. That was found in a test, never seen in the app.

Seen on a PC with the phone's system: push turned off and on again, and another address entered, with a made-up ntfy server that logs its connections; 18 pages in German and French on a screen of 360 points, also with larger text; starting with the app lock's file cut short, missing and damaged: TrueCtrl stayed locked; 400 starts, half of them on one processor core and half of them with the app lock on. On a Fairphone 6: the update from the version before with a PIN, a wrong and the right PIN, and five locked starts. Not seen on the phone itself: push.

## v1.0.31 (2026-12-31)

**Fixed:** **A quota that is no plain number is refused.** The field for a dataset's quota also took texts like "inf" or "1e5" as a number: "inf" would have asked TrueNAS for the largest quota there is. Now only digits with a decimal point or comma count; anything else is marked in red and Save waits.

- Cloning a snapshot no longer offers to clone onto the dataset it was taken from; TrueNAS would have refused that.

Tested on a PC with the phone's system against a stand-in for TrueNAS that keeps what it is sent: datasets and SMB and NFS shares made, changed, saved and read again, a user and a group added; snapshots taken, cloned, rolled back and deleted; cron jobs run and turned off, a virtual machine started, a restart asked for, and the configuration backup saved to a file. On a Fairphone 6: the update from 1.0.30 with a PIN, a wrong and the right PIN, and locking again.

## v1.0.30 (2026-12-31)

**Fixed:** **The settings page shows what was read from a file.** After "Import settings" it went on showing the choices from before until you left it; now it shows the new ones at once and stays where you were. In large text, a page that was open while the phone was on its side fits the screen again afterwards. After a window to save a file, the app could now and then close by itself; that is fixed. Tested on a PC with the phone's system and made-up data: settings saved to a file, every choice changed and the file read back, with the page compared before and after and after a restart; 400 starts with and without a PIN. On a Fairphone 6: the update from 1.0.29 with a PIN, a wrong and the right PIN. Not tried: a real server.

## v1.0.29 (2026-12-31)

**Fixed: two panels with large text and the phone on its side.** The menu of a snapshot and the question for the two-factor code were then higher than the screen: "Delete" was half cut off, and the close button was out of sight. They now scroll, and the close button stays in sight.

**Easier to compare:** when you add a server with its own certificate, the fingerprint is shown in groups of four.

Checked on a PC with the phone's system and made-up data: both panels upright and on their side, also after a wrong code, in English and German, at normal and twice the text size, and on a screen of 360 points. On a Fairphone 6: updated from the last version with an app PIN, a wrong and the right PIN, five starts, and the snapshot menu in a window as large as the turned screen. Not tried: turning the phone itself, a real finger on the screen.

## v1.0.28 (2026-12-31)

**"Forgot PIN?"** now asks this phone's keyring first. When the keyring had been locked while the PIN page was up and its question was closed or not answered, the servers with their sign-ins and TrueCtrl's settings were deleted, and only then it turned out that the lock couldn't go. Now nothing is deleted until the keyring is open. (Found in tests on a PC with the phone's system.)

**Narrow screens:** in larger text, the cards Memory and Storage stand below each other when there is no room for two. They made all five tabs slightly wider than a window 360 px wide.

Tested on a PC with the phone's system and made-up data: "Forgot PIN?" refused at the phone's question, and with the keyring locked after the PIN page came: its question closed, not answered for two minutes, answered after 25 seconds, and a PIN typed meanwhile, with the app's files compared before and after; the PIN page; the pages in a window 360 px wide, in normal and larger text, in German and French; the first pages left alone for 30 seconds. On a Fairphone 6: the update from 1.0.27 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: the phone's own password prompt and fingerprint reader.

## v1.0.27 (2026-12-30)

**Turning the app lock off:** a sign-in that was saved at that very moment could be saved in the locked form and be lost, so the app asked to sign in again. What is saved while the lock goes off now stays readable, and if the lock stays on after all, everything is locked up again. (Seen in ProxCtrl on a PC with the phone's system; TrueCtrl worked the same way, but it wasn't seen there.)

**Very large text:** the hints in empty fields get smaller letters instead of being cut off. Filters and time ranges stay on one line, with the chosen one always in view. The buttons in the app's own questions show their whole text, and the names of iSCSI targets are no longer given a hyphen that isn't part of them.

**Pools:** on Overview the percentage stands a little apart from the name beside it.

**German:** dates are written with their dot ("29. Dez. 2026"), and long words break where they should.

Tested on a PC with the phone's system and a made-up TrueNAS server: every page, light and dark, in normal and in very large text, in English, German and French, upright and on its side, and with very long names; a sign-in saved while the app lock was being turned off, and with the lock staying on; the keyring shut, refused, and opened later, with and without a PIN, and with the newer keyring service oo7, new and moved over; the PIN page with a keyboard and by touch, "Forgot PIN?" refused and agreed to; 400 starts, half of them locked. On a Fairphone 6, also with the made-up server: the update from 1.0.25 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: a real TrueNAS server, the phone's own password prompt and fingerprint reader.

## v1.0.25 (2026-12-30)

With the phone on its side, the page for your PIN goes back to its top after a wrong PIN, so you see "Wrong PIN" or how long to wait. Before, that text stayed out of sight when you had scrolled down to the lower digits. When the phone asks for the keyring's password while the app is locked, you can type your PIN meanwhile: the page says that it waits and opens by itself once you've answered. With very large text, a server's and a pool's name, the tabs, the fields of a share and what you have to type before a restart stay whole, a disk's page fits the screen, and longer details and headings go on in more lines. The back button of the console can be read in light mode. After you said no to the keyring's question, "Retry" asks it again. A drawing (SVG) made so that it never finishes could keep TrueCtrl from answering; it is left out now. Checked on a Fairphone 6 with made-up data and a test build of the same code: updated from 1.0.24 with a PIN, a wrong PIN refused, PIN changed, after a restart the old one is refused and the new one opens. On a PC with the phone's system: the lock page on its side at two text sizes with wrong PINs, the wait and the right PIN, the pages in very large text, the console in light mode, a keyring that doesn't answer, a sign-in missing from the keyring, the PIN typed while the keyring's question is up. Not tried: turning the phone itself, a real finger.

## v1.0.24 (2026-12-30)

**Fixed: app icons and screenshots can't keep the phone busy any more.** TrueCtrl looks at a picture of the app catalog before it opens it: damaged JPEG XL files, drawings (SVG) that aren't simple and pictures of far too many pixels show the usual sign instead. They could make the system's picture reader run without end or take all memory.

**Very large text and long names:** the form with an app's settings stays inside the screen when its labels are long, and titles, disk, dataset and pool names use up to three lines before they are cut. "Datasets" and "Datenträger" under Storage no longer break in two.

**The lock page:** with a keyboard, Enter gives the PIN and doesn't type the last digit again; with the phone on its side the page starts at its top. "Forgot PIN?" says that it waits for your phone's password and that nothing was deleted when you don't give it, and it stops when the app was opened with a finger meanwhile.

Tested on a PC with the phone's system and a made-up server: a damaged JPEG XL file, one that looks like a PNG, a drawing made to never end and a PNG of 60,000 by 60,000 pixels as screenshots, beside good ones; 18 pages in German and French in very large text and with long names; the PIN page with a keyboard, upright and on its side, "Forgot PIN?" refused and agreed to; 400 starts, half of them locked. On a Fairphone 6, with the same made-up server: the update from 1.0.23 with a PIN, a wrong and the right PIN, "Forgot PIN?" refused, five starts while locked. Not tried: a real TrueNAS, the phone's own password prompt and fingerprint reader.

## v1.0.23 (2026-12-29)

**Fixed: a finger can move along the graphs of a disk to read the values.** Until now a drag to the right closed the page. A swipe that starts at the left edge of the screen still goes back. The "Read me" of an app in the catalog now scrolls when your finger is on the text; before, the page stood still and the text was marked instead. With a mouse you can still mark it and copy it. Short notices such as "Saved" stay on one line. Tested on a PC with the phone's system, a finger on its screen and a made-up server, in normal and in very large text. On a Fairphone 6, with a pointer: the update from 1.0.22 with a PIN, and a disk's graphs. Not tried: a real TrueNAS server, and a real finger on the phone.

## v1.0.22 (2026-12-29)

**Better:** when you turn the phone while typing, or the keyboard opens, the field you type in stays in sight and you go on typing in it. In long texts, such as the settings of an app or the networks of an NFS share, the page follows the line you write.

**Better:** with the phone on its side there is more room. "Connection problem" takes one line there; tap on it to read what is wrong. While the keyboard is open it makes way for the field you type in.

**Fixed:** without a connection and with the phone on its side, a page that wasn't loaded yet showed only half of its picture, and its text couldn't be reached. The page scrolls now.

**Fixed:** Enter does what the main button does in the questions for a passphrase, a new group and the Proxmox VM.

**Fixed:** "Forgot PIN?" only says it is done when TrueCtrl's keys are gone from the keyring too. If the keyring doesn't answer, the app lock stays on and you can try again. And when a sign-in can't be saved because of the keyring, TrueCtrl says so.

**Fixed:** the app PIN and the saved sign-ins survive a change of the phone's keyring service (from gnome-keyring to oo7). Before, a PIN changed after such a switch could end up in the keyring twice. Found by testing on a PC. Also closed: in rare cases a check at the start could keep the app from opening (seen in another Ctrl app, not in this one).

**Better:** at a large text size long answers, lines and texts in forms are shown whole, also after the phone was turned.

Checked on a Fairphone 6 with a made-up server: update from 1.0.21 with a PIN, a wrong PIN refused, the server still there. The rest was checked on a PC with the phone's system.

## v1.0.21 (2026-12-28)

The questions before installing a TrueNAS update and before taking a snapshot fit on the screen again. In Dutch, and in every language with large text, they ran off to the right, and the Install button could be out of reach.
- **Fixed:** The message after starting an update is shown whole, with its Jobs button under it when there is no room beside it.
- **Fixed:** A required setting of an app no longer says it is required twice.
- **Fixed:** "Couldn't set up fingerprint unlock" no longer shows up when you leave Settings while your finger is asked for.
- **Fixed:** With large text, long button names in questions are whole, on two lines, instead of ending in "…".

## v1.0.20 (2026-12-27)

Leaving Settings while TrueCtrl asked for your finger could still turn fingerprint unlock on. The question now ends when you leave the page. (Seen on a Fairphone 6 with a stand-in fingerprint reader; not tried with a real finger.)

- A screen reader says what the account button is, not only its letter.
- With very large text the form with an app's settings fits the screen; its headings and button wrap.

## v1.0.19 (2026-12-27)

**Fixed:** - With very large text and fingerprint unlock on, the lock page was wider than the screen in German and Dutch. It fits now, and the words of the fingerprint button take two lines.

Tried on a Fairphone 6 and on a PC with the phone's system, with a stand-in server and a stand-in fingerprint reader, with the update from 1.0.18; the PIN, the sign-in and the settings stay. Not tried with a real finger.

## v1.0.18 (2026-12-26)

Better:

- When a server refuses your password or API key, TrueCtrl no longer sends it over and over by itself, because some servers block you after a few tries. You get one notification; it tries again after a tap on Retry, a new sign-in or a new start. A sign-in page of a proxy or a VPN in between doesn't count as a refusal: it goes on trying by itself.
- A long press on a button in Jobs works, also while the list renews itself. Before, the press was lost. The same for the switches under Sharing and Protection.
- Dates and schedules are in the app's language, for example "Jeden Mittwoch".
- Pages no longer run off the screen with very large text in German and French, and the dots of a long PIN stay on the screen.
- A screen reader reads the delete key of the PIN pad by its name.
- The corners of a long message no longer cut into its words.
- Settings and other files you save are written whole: when that fails, the file from before stays. (Found by reading the code.)

Security: stricter checks when you change the PIN, turn on the fingerprint or turn off the app lock. A saved sign-in that can't be read is said, and nothing is sent in its place.

Tried on a Fairphone 6 with a stand-in server and a stand-in fingerprint reader, with the update from 1.0.17; the PIN, the sign-in and the settings stay. German and French at double text size and the names for a screen reader on a PC with the phone's system. Not tried with a real finger or a real TrueNAS server.

## v1.0.17 (2026-12-25)

While this phone's keyring didn't answer, TrueCtrl said that your session had ended and asked you to sign in again, and stopped trying. Now it says what is wrong and signs in by itself as soon as the keyring answers. Copies for offline use are never written as ordinary files any more, and those that can't be opened while the keyring is silent stay for the next time; they were deleted, going by the code. What background checks already told is remembered while the keyring is silent, so the same alert doesn't come at every check; an alert told only during that time can come once more after TrueCtrl was closed. Notifications about a server go away when you remove it. The keys of the PIN page stay in place while its text changes; at large text, taps could miss. New: short vibrations on tabs, switches and PIN keys, and a firmer one for a wrong PIN, in the same places as on Android. They follow the phone's own feedback setting. Fingerprint not tried.

## v1.0.16 (2026-12-25)

A damaged file on this phone (settings or saved servers) no longer makes TrueCtrl start over without a word: what can still be read stays, the damaged file is kept as a copy, and you are told once. When you remove a server, its notifications only go once the removal is saved on this phone. **Security:** when the app lock's own file is damaged or gone, TrueCtrl stays locked with your PIN, or waits for the phone's keyring.

## v1.0.15 (2026-12-25)

Security: while TrueCtrl is locked, open menus and windows are hidden too. They come back when you unlock it, with what you typed.

## v1.0.14 (2026-12-24)

If your phone's keyring doesn't answer, TrueCtrl says so and no longer counts your PIN as wrong, and turning off the app lock then can't cost you a saved sign-in any more. After wrong PINs, a wait that is over no longer starts again when you open TrueCtrl again.

## v1.0.13 (2026-12-23)

"Forgot PIN?" now erases everything TrueCtrl keeps on this phone (servers, saved data, ntfy settings, other settings) and says exactly what goes, as on Android; cut off halfway, it finishes at the next start.

## v1.0.12 (2026-12-23)

The overview uses about a sixth of the processor time it did while you look at it. "Forgot PIN?" erases your servers and kept data before the lock comes off, and finishes at the next start if it was interrupted. Long texts and amounts no longer get cut off at large text, and the texts say correctly where the keys are kept on Linux.

## v1.0.11 (2026-12-22)

**Fixed:** the user mapping of an NFS share is now in Dutch, French and German too.

## v1.0.10 (2026-12-22)

**New:** change an installed app's settings, with a warning when another app already uses the port, and go back to the version before an upgrade, with its data if you choose. Add users and groups and change a user's password, network folder access, SSH keys and groups. Certificates that expire within 30 days show on Overview.

## v1.0.9 (2026-12-22)

With the app lock on, TrueCtrl stayed offline after you entered your PIN at start, until you came back to it later. It connects right away now. If the keyring does not answer at start, the app no longer risks making a new key in place of the one your saved sign-ins are sealed with.

## v1.0.8 (2026-12-22)

Tapping the tab you are already on scrolls it back to the top. Messages show above the tab bar and wrap instead of being cut off. Add server now advises a separate TrueNAS user when you sign in as root, admin or truenas_admin. An app upgrade without a version number reads "Upgrade available". App shortcuts for Alerts, Storage and Shell.

## v1.0.7 (2026-12-16)

App lock hardening: the lock survives a deleted lock file, "Forgot PIN?" asks for the phone password, and the app locks when the screen locks. Plain HTTP is only accepted for new servers on your own network.

## v1.0.6 (2026-12-16)

Final review on a real phone: layout and text fixes (labels no longer cut off, in all four languages), lower idle CPU use where found, and screenshots for GNOME Software. Details in the commits.

## v1.0.5 (2026-12-15)

The floating tab bar sits lower: 12 px above the bottom edge instead of higher up, with lists, mini player, buttons and toasts moved along.

## v1.0.4 (2026-12-15)

Full review: memory leaks fixed, lower idle battery use, smoother scrolling with the Android blur, text grows with the system text size, no keyboard popping up on page open, a "Run in the background" switch where the app can run in the background, translations and dates in your language, and many smaller look and stability fixes.

## v1.0.3 (2026-12-14)

Can hand its notifications to NtfyCtrl, the shared ntfy service: one small background process for all Ctrl apps instead of each app staying resident. Notifications look exactly the same. Without NtfyCtrl the app works on its own as before.

## v1.0.2 (2026-12-14)

Screens line up with the Android app: content and top bars 20 px from both edges, no doubled top bar padding.

## v1.0.1 (2026-12-14)

The Ctrl Tonal look of the Android app: colours from one tone (colour from the system accent by default), floating tab bar, new hero, cards, switches and top bars, new app icon, system fonts. CPU hero ring and the TRUE/CTRL wordmark.

## v1.0.0 (2026-12-14)

First release.
