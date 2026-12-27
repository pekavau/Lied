# Lied reader app — design

The app a musician plays from: on a phone at the march, on a tablet at the
stand. This is a **first draft** (December 2026) from one real-world try with
other people's apps; nothing is built. The server's design is in
[design.md](design.md).

Each statement is one of three:

- **Decided** — settled by the maintainer.
- **Proposed** — a suggestion that holds until someone objects.
- **Open** — needs an answer; collected under [Open questions](#open-questions).

## Why an own app

The try-out: a march book of 49 parts on an Android phone, synced from Lied
over WebDAV by one app and shown by another. Syncing and reading work. What
does not:

| App | Takes the synced folder | Swipes to the next piece |
|---|---|---|
| Librera (PDF reader) | yes | no, only within a PDF |
| MobileSheets (sheet music) | no | no, only within a PDF |
| SheetScroll (sheet music) | no, only files picked one by one | not tried; it reads the bars and listens along, which is not wanted |

- **Swiping.** Of the 49 parts, 46 are a single page. Swiping within a PDF is
  therefore almost useless, and swiping *across* them is the main gesture.
- **Setup.** It took two apps, a typed address, a 48-character password and a
  sync task, and failed several times on the way.
- **Options.** Every one of these apps has far more of them than a musician
  needs.

## Principles

**Decided**

1. **A dumb sheet-music display, not a smart music app.** It shows the page. It
   does not recognise bars, listen, or turn pages by itself.
2. **Far fewer options, easier syncing, a simpler experience** than the apps
   above.
3. **Musicians do not deal with software** when a concert or a show is put
   together. Versions and updates are invisible, or a single unmistakable
   prompt.

**Proposed**

4. **The music on the device always opens**: offline, without a server, with an
   outdated app, with an expired login. Nothing may stand between the player
   and a part that is already there.
5. **No setting without a reason** written in this document.

## The first version

**Proposed.** Small enough to replace the sync app and the PDF reader for the
march book, and nothing more:

- **Set up once** by scanning a QR code from Lied's *App passwords* page;
  typing address, username and app password remains possible.
- **Sync by itself** whenever the server can be reached. No folders, no tasks.
- **Pick a collection**, see its pieces in order with number and title. With
  only one collection, open it directly.
- **Swipe** from page to page and on to the next piece (**decided**).
- **Jump to a number** (UC-18): call up `12a` in as few taps as possible.
- **Keep the screen on** while a part is open.
- **PDF only** (**decided**).
- **Phones and tablets** (**decided**). The phone is for small
  formats such as marches, the tablet for A4 at concerts and shows. One page at
  a time is enough on both; two side by side can come later.

A concert program (UC-17) needs nothing extra: it is a collection played in
order.

**Next after that:** scanned images (PNG, JPEG), see *Display*.

**Later, not in the first version:** private library, files that are only on the
device, personal annotations, reading the conductor's annotations,
acknowledging parts, the principal's coverage view, page-turn pedals.

**Never:** what design.md lists as *Out of scope*, and anything that needs the
app to understand the music.

## The parts

### Where music comes from

A local library next to the synced music is **decided**, and that it is clearly
marked as such. The rest of this table is **proposed**:

| Kind | What it is | Marking | When |
|---|---|---|---|
| My parts | assigned to the player in Lied | time of the last sync | first version |
| My library | the player's private folder in Lied (`/users/<user>/library/`) | time of the last sync | later |
| Only on this device | files opened from the phone or tablet | "Only on this device" | later |

- "Not in sync" was considered for the last one, but sounds like an error or a
  sync still to come. What matters is that no copy exists anywhere else.
- Sync never touches files that are only on the device. "Add to my library"
  uploads one.
- Swiping and jumping work the same in all three.

### Sync

**Proposed**

- One way, from Lied to the device, for *My parts*.
- A replaced part is fetched silently, at most with a small "updated" mark. **A
  piece that is open is never swapped** under the player's eyes.
- A new file replaces the old one only once it has arrived completely.
- An incomplete or failed listing deletes nothing. The server keeps
  its side of this: a list it cannot complete is an error, never a shorter list.
- Pieces that are no longer assigned disappear, but never while the collection
  is open.
- Problems show as one quiet line ("Last updated on Friday"), not as a dialog.
  Only a refused login asks for something, because only the player can fix it.

**Source: `/v1`, not WebDAV** (**decided**). WebDAV would work today, but it is a
folder made for other people's apps:

| | `/v1` | `/my-parts/` over WebDAV |
|---|---|---|
| Title and number | the real ones: "Schützen-Marsch", `3` | only a file name: `003-schuetzen-marsch` |
| Identity of a piece | a permanent id: renumbering changes the number, nothing is downloaded again | the file name: renumbering makes it another file |
| Later features (acknowledging, annotations) | belong here | not possible |
| Staying compatible | one contract, already written down and tested | a second one to keep stable |

Starting on WebDAV would mean replacing the sync later, on devices already in
use. `/my-parts/` stays for everyone who prefers another app.

**The sync list is one request** (built, #146): `GET /v1/me/parts` gives every
part with collection, number, title and files. The app

- fetches the file ids it does not have, since an id stands for its content;
- skips a file without a `size`, which is still being uploaded, and keeps what it
  has for that part;
- checks the length of what it downloaded against `size`;
- acts only on a complete pass, in which every page had the same `revision`, and
  removes parts only then. An unchanged `revision` means nothing to do.

**Still to build on the server** (**proposed**, #147):

**A login for devices.** `/v1` takes a bearer token that needs the account
password and lasts 30 days. Proposed: `POST /v1/tokens` also accepts an app
password and returns a short-lived token, which the app renews by itself.
Revoking the app password then ends the access when the token runs out, without
a separate refresh token. Such a token must allow only what the app needs: a
lost phone of an archivist must not open the archive for writing.

### Display

**Proposed**

- One page fills the screen, in either orientation: a landscape march on a phone,
  a portrait A4 page on a tablet. No toolbar while playing; a
  tap in the middle shows it.
- Swipe left and right turns, and so does a tap at the edge. The last page of a
  piece leads to the first of the next; number and title appear briefly on
  entering another piece.
- The neighbouring pages are rendered ahead, so that turning is instant.
- The app reopens where it was left.
- **Images** (after the first version): shown directly as a page, without
  converting them to PDF. Drawing a picture is the easier part of a display app,
  and the stored file stays what was scanned. Several photos of one part must
  become pages in a fixed order; sorting by file name is the simple rule. TIFF,
  which Lied stores too, is not a format phones display by themselves and
  probably needs a conversion.

### Login and safety

**Proposed**

- The device holds an app password, never the account password, in the
  platform's key store. Losing the device means revoking one entry.
- The QR code carries address, username and the new app password. It is shown
  once, like the password itself.
- Plain `http` has to work, since bands run Lied in their own network; the app
  says once that the connection is not encrypted. iOS refuses plain `http` by
  default, so the app has to declare the exception.

## Versions

**Decided:** principle 3. **Proposed**, how to get there: compatibility is the
rule, the prompt the rare exception.

- **Old app, newer server.** Within `/v1`, things are added, never removed or
  changed. A real break becomes `/v2`, with `/v1` kept
  alongside for a while.
- **New app, older server.** The harder half: every band runs its own server and
  some rarely update. Lied refuses fields and filters it does not know, so the
  app cannot simply try. It has to ask what the server supports and leave out
  the rest.
- **When an update really is needed**, one message and one button: "Update needed
  to sync. Your music still works." If the server is the outdated side, the
  message says to tell whoever runs it.

**To build on the server before the first release**, because an app already
installed cannot be fixed from here:

1. A CI check that fails on a breaking change. Today's snapshot test only shows
   *that* the contract changed.
2. A way for the app to ask the server for its version and what it supports.
3. A CI run of the app against an older server release, not only the current one.

## Repository and releases

- **Decided:** the app lives in this repository. Server and app changes that
  belong together go into one PR, and the contract exists once. It can still be
  split off later with its history.
- **Proposed:** a folder `app/`, its own version number and releases, and CI
  jobs that run only when the app or the contract changes.
- The danger of a shared repository is to assume that both sides are equally
  new. They will not be; see *Versions*.

## Technology

**Decided:** Android is built and released. iOS stays a **theoretical version**
for now: nothing is done that rules it out, but it is neither tested on devices
nor released. **Proposed: Flutter**, one code base for both.

| | For | Against |
|---|---|---|
| **Flutter** | one code base for Android and iOS; PDF rendering with PDFium through [pdfrx](https://pub.dev/packages/pdfrx) (MIT) | another language and toolchain (Dart) |
| **Two native apps** (Kotlin, Swift) | closest to each device | everything is built and maintained twice |
| **Web app (PWA)** | no store, no installation, always current | offline storage may be cleared by the browser; needs HTTPS, which many small installations lack; weakest where principle 4 matters most |

Before settling, a small trial has to show that swiping through 49 PDFs is
instant on a mid-range phone.

Things to know:

- **iOS** builds need Xcode on macOS, and there is no Mac. GitHub's standard macOS
  runners are [free for public repositories](https://docs.github.com/en/billing/concepts/product-billing/github-actions),
  so CI can at least build the iOS version and show when something breaks it
  (**proposed**). Finding a fault that only occurs on an iPad would still need a
  Mac and an iPad.
- **Releasing on iOS** needs Apple's developer program,
  [99 USD a year](https://developer.apple.com/help/account/membership/fee-waivers/).
  Recognised nonprofit organisations can apply to have it waived. Without it an
  installed app [expires after 7 days](https://developer.apple.com/support/compare-memberships/).
- **Android** is tightening installation from outside the Play Store: apps from
  developers not registered with Google were announced to be blocked in phases
  [from September 2026](https://f-droid.org/en/2026/02/24/open-letter-opposing-developer-verification.html).
  The current state has to be checked before choosing how to distribute the app.
- Dependencies follow the licence rules in [CLAUDE.md](../CLAUDE.md); a
  counterpart to `cargo deny` is needed for the app.

## Open questions

1. **When does iOS become real?** For example once enough players ask for it, and
   someone with a Mac helps or the fee is covered.
2. **Device tokens:** exactly what may they do? Reading one's own parts is
   enough for the first version.
3. **Jumping to a number:** a number pad, or a list to scroll? To be tried
   outdoors.
4. **Several bands or servers** in one app: `GET /v1/me/parts` already covers
   several bands on one server. Are several servers needed?
5. **How players get the app:** Play Store, F-Droid or a download from the
   band's own Lied?
6. **Languages:** German and English from the start?
7. **Name** of the app.

## Notes from real events

To be filled in. For each event:

- What held things up, and how long it took to have the right piece in front.
- Sun, rain, gloves, screen going dark, battery, phone holder.
