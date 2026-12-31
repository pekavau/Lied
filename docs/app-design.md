# Lied reader app — design

The app a musician plays from: on a phone at the march, on a tablet at the
stand. This is a **draft** (December 2026) from one real-world try with other
people's apps and a small trial of our own. So far the app logs in, syncs,
shows the music and finds a piece by its number. The
server's design is in [design.md](design.md).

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

## Where it is used

In this order of importance (**decided**):

1. **Performance.** Either a concert program, one piece after the other (UC-17),
   or a number called from a standing collection (UC-18).
2. **Rehearsal**, of the whole ensemble or of one section (UC-21). The conductor
   names a piece and a bar number or letter, and everyone starts there.
3. **Practice** at home (UC-14). The player picks the pieces, from the private
   library or in any other way.

On the march, someone calls a number (in the maintainer's band the first
flugelhorn), everyone looks it up and puts the book back on the instrument, and
the drum major starts some time later. There is enough time: finding the piece
reliably matters more than finding it fast.

**Proposed:** one playing screen for all three and no mode to choose. Only the way
to a piece differs, and the app knows a program from a standing collection. What
really differs has to be tried out.

| Context | Way to the piece | Also needs |
|---|---|---|
| Concert program | choosing it opens the first piece, then swiping | |
| Standing collection | choosing it opens the number pad | |
| Rehearsal | number or title, in any order | paging back quickly; later [markings](#markings) (UC-15, UC-16) and [another part](#playing-another-part) |
| Practice | search by title across all collections | later the private library |

Starting the app again leads back to the page that was open last, in every
context.

The player finds the bar or letter by eye. Jumping to it would need an app that
understands the music (principle 1).

## The first version

**Proposed.** Small enough to replace the sync app and the PDF reader for the
march book, and nothing more:

- **Set up once**, without the console: scan the band's QR code or type the
  address, then log in; see *Login and safety*.
- **Sync by itself** whenever the server can be reached. No folders, no tasks.
- **Pick a collection**, grouped by band if the player has several (UC-14): two
  bands may both have a "Marschbuch". With only one collection, open it directly.
- **Swipe** from page to page and on to the next piece (**decided**).
- **Jump to a number** (UC-18), or find a piece by its title; see *Finding a
  piece*.
- **Keep the screen on** while a part is open.
- **PDF only** (**decided**).
- **Phones and tablets** (**decided**). The phone is for small
  formats such as marches, the tablet for A4 at concerts and shows. One page at
  a time is enough on both; two side by side can come later.

A concert program (UC-17) needs nothing extra: it is a collection played in
order.

**Next after that**, in this order:

1. [Markings](#markings): high priority (**decided**). Every musician in every
   band writes into their parts, so without them the app does not replace paper
   in a rehearsal.
2. [Playing another part](#playing-another-part), and scanned images (PNG, JPEG),
   see *Display*.
3. [The conductor's view](#the-conductors-view).
4. [Working on the archive](#working-on-the-archive), the largest step.

**Later, not in the first version:** private library, files that are only on the
device, acknowledging parts, the principal's coverage view, page-turn pedals.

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

**Decided** and built (#159), except for the "updated" mark:

- One way, from Lied to the device, for *My parts*. Only markings, later, go the
  other way.
- A replaced part is fetched silently, at most with a small "updated" mark. **A
  piece that is open is never swapped** under the player's eyes.
- A new file replaces the old one only once it has arrived completely.
- An incomplete or failed listing deletes nothing. The server keeps
  its side of this: a list it cannot complete is an error, never a shorter list.
- Pieces that are no longer assigned disappear, but never while the collection
  is open.
- Problems show as one quiet line ("Last updated on Friday"), not as a dialog.
  Only a refused login asks for something, because only the player can fix it.
- It runs when the app comes to the front and every five minutes while it is
  there, one minute after a failure. **Not in the background:** a phone that has
  not opened the app since yesterday gets the change on opening it. To be judged
  in use.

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

**The login** (#147): the app sends the username and an app password to
`POST /v1/tokens` and gets a token for one hour, which it renews by itself. The
token only reads the user's own parts, whatever their role, so a lost phone of
an archivist does not open the archive. The app

- on a 401 from another request asks for a new token; if that is refused too,
  the app password was revoked, and the app says so and keeps the music it has;
- on a 429 waits and tries again. The login limit counts per address, and a
  whole band in one wireless network has one address. So the devices spread
  their attempts out, further each time.

### Display

**Proposed**, and built that way (#160) except for the images. Not yet tried on a
tablet.

- One page fills the screen, in either orientation: a landscape march on a phone,
  a portrait A4 page on a tablet; see *Rotation*. No toolbar while playing;
  everything else is behind a tap in the middle, see *Finding a piece*.
- Swipe left and right turns. The last page of a piece leads to the first of the
  next; the title appears briefly on entering another piece.
- **The piece's number is always there** (#167), top right, white on black so that
  nobody takes it for a number printed on the sheet. It is large where there is
  room beside or above the page, and small in the margin of the paper where the
  page fills the screen. It belongs to the page and moves with it.
- With more than one collection on the device, the collection's name stands in
  front of the title, and with more than one band the band's name too. The app
  can tell by itself, so there is no setting. To be tried out.
- **No zoom** (**decided**, for now). Nobody can move a page around while playing;
  zoom would only help together with an app that listens and moves the page, which
  is not wanted (principle 1). It worked well in the trial, so it can be added if
  practice shows a need. Writing [markings](#markings) is another matter.
- A tap at the edge does **not** turn the page: raindrops, a sleeve or a hand
  gripping the phone would do it by accident.
- A piece without a PDF, or whose PDF has not arrived yet, still has its place:
  number, title and "No PDF for this piece". Left out silently, the player would
  swipe to the wrong piece without noticing.
- The same holds for a **piece the player has no part in**. The sync list leaves
  it out, so that nobody learns what they do not play, but its place shows as a
  gap in `position`, which the server keeps dense. The app shows "No part for
  you" there, in a program with the number, and one such page for several
  missing pieces in a row. Pieces missing at the end cannot be noticed this way.
- **Two parts in one piece** are one place, not two: a player may hold both the
  trumpet and the flugelhorn part (UC-19), or a second part assigned in advance
  for someone who will be missing. Swiping goes through one of them, and a small
  switch on the page leads to the other. The app remembers the choice for each
  piece.
- The neighbouring pages are rendered ahead, so that turning is instant: three in
  each direction. On a Fairphone 4, 43 fast swipes through a march book showed no
  empty page.
- The app **reopens at the page that was open last**, if music was open.
- **Images** (after the first version): shown directly as a page, without
  converting them to PDF. Drawing a picture is the easier part of a display app,
  and the stored file stays what was scanned. Several photos of one part must
  become pages in a fixed order; sorting by file name is the simple rule. TIFF,
  which Lied stores too, is not a format phones display by themselves and
  probably needs a conversion.

### Finding a piece

**Proposed**, and built that way (#161). Not yet tried on the march.

- A tap in the middle of the page opens a **number pad** with large keys. The same
  screen leads to the list, the other collections and the time of the last sync.
- The title appears while typing, and "Open" confirms: `4` may be the start of
  `41`.
- A number that is not on the device says "No part for you, or no such number":
  the app cannot tell the two apart.
- No letter keys. If there is a `12a`, typing `12` offers `12` and `12a`.
- The list of all pieces is one tap away, with a search by title through all
  collections, umlauts or not. The other collections are in the same list.
- Going back leads to the page that was open.
- Choosing a program opens its first piece, choosing any other collection the
  number pad. With one collection only, the app starts there: on the number pad,
  or on the list of a program.

### Rotation

**Decided:** a phone stays in landscape wherever the instrument points, larger
devices turn, and the whole app behaves the same, login included (#172). Not yet
tried on the march.

- **One landscape, not both.** With both, the page would turn over when the
  instrument is raised or lowered. Because holders differ, the player can choose
  the other way up.
- The choice is with the colours, for each device: always landscape, landscape
  the other way up, always portrait, or turn with the device. Until the player
  chooses, a device whose display is narrower than 600 dp stays in landscape and
  a larger one turns. A phone that unfolds changes with it.
- **Some large devices turn anyway:** from Android 16 no app can fix the
  orientation of a display 600 dp wide or wider, and iPads have limits of their
  own. The app says so beside the choice. The web version turns with the
  browser and offers no choice.

### Colours

**Decided:** Lied's own colour, and that both the band and the musician can choose
another one (#168). The rest is **proposed**, and built that way.

- **The music is black on white**, whatever the device is set to: that is how it
  is printed and reads best in sunlight. The piece's number has the same strength.
- **Everything around it follows the device's light or dark setting**, unless the
  musician chooses one of the two.
- **Lied's colour is a muted pinkish purple**, lighter in the dark, for what can be
  tapped. The accent colour some devices have is not used, so that the app
  looks the same when one player explains it to another.
- **The band can choose another colour for everyone, and each musician another
  one on their device.** The musician's choice comes before the
  band's, the band's before Lied's. Light or dark is the musician's alone.
- The owner sets the band's colour in the console's *Settings*. It arrives with
  the list of parts, so it is there offline, and the device login reads nothing
  else for it. The musician chooses from eight colours, behind the palette at the
  bottom of the first screen; it is not offered over the music.
- **Any colour can be read.** What is chosen is a wish: the app darkens it until
  it stands out from the light background, and makes it paler in the dark, where a
  strong colour glares. A test goes through many colours.
- **With several bands**, a collection has the colour of its band. What belongs to
  no single band has the musician's choice or Lied's. Not yet tried by a player
  with two bands.
- **No meaning by colour alone.** Not everyone can tell red from green, and the
  sun washes colours out: there is always a word or a sign as well.

### Markings

There are two kinds, and they work differently:

| | My markings (UC-15) | Instructions (UC-16) |
|---|---|---|
| What | breath marks, fingerings, reminders | a general pause, a ritardando, a cut, a choice of style |
| For whom | the player alone | everyone, or one section |
| Written by | the player | conductor or owner for everyone, a principal for their section |
| Form | strokes on the page | a short text with its place: "Bar 45: G.P." |

**Decided:** they have high priority, and a player's own markings are **private**
unless the player shares them. The rest is **proposed**.

#### My markings

- **A mode of its own**, entered from the screen behind the tap in the middle.
  While playing, a touch never draws anything, and while writing, a swipe never
  turns the page.
- **Few tools:** pen, eraser, undo.
- **Zoom while writing.** Nobody writes a breath mark with a finger on a phone at
  full-page size. Leaving the mode shows the whole page again.
- **The PDF stays untouched.** Markings are a layer above it, tied to the part and
  the page.
- **Saved on the device at once**, without a connection, and uploaded later. With
  two devices, strokes from both are kept; nothing is overwritten.
- **A replaced part keeps its markings.** The app says that the part has changed,
  since they may no longer sit in the right place.
- **Sharing** is a switch for each part, for everyone who plays that part: a
  substitute then sees the regular player's bowings. Without it nobody else sees
  the markings, staff included.

#### Instructions

- **They are texts, not strokes.** The same bar is somewhere else on every part, so
  what the conductor draws on one page cannot appear on another, and the app does
  not know where a bar is (principle 1).
- **A small mark on the page** shows that the piece has instructions; a tap opens
  the list, ordered by place, each with its author. New ones are marked as new.
  A player who wants one at its bar writes it there as a marking of their own.
- **Who may write what follows from the role,** so there is nothing to choose
  for a player. Conductors and principals write them in the app or in the console,
  and see for whom: "Everyone" or "Flugelhorns".
- **They belong to the piece** (**decided**, for now), as global annotations do
  today. In practice some belong to the conductor, and another one wants another
  style; some to one concert, for example when the oboist is ill and parts change.
  Until that turns out to be a burden, the author's name tells whose they are, and
  what held for one evening is deleted afterwards.
- **Later, perhaps:** dragging an instruction from the list to its bar on the
  player's own page, where it stays and shows when it is changed or withdrawn.

#### What the server needs

- A place for a player's layers on `/v1`. Today's personal annotations are whole PDFs
  written over WebDAV, one file per name, without strokes that could be merged.
  They stay as they are, with their own rule on who reads them (#124).
- Global annotations are the start for the instructions. Missing are the place in
  the piece, the section they are for, the principal's right to write them, and
  the players' right to read them: only staff can today.
- The device login may write for the first time: its user's own markings on parts
  they play, and instructions where the user's role allows it. Nothing else.

### Playing another part

When a player is missing in a rehearsal, someone else has to play their part,
usually on the same instrument. Rarely it is another one, such as an oboe solo on
the trumpet. On paper one takes the absent player's sheet. The app reads only
assigned parts, and assigning one in the console takes too long in the middle of
a rehearsal.

**Proposed**, for the version after the first:

- **"Other parts"** on the playing screen lists the parts of the open piece, the
  player's own instrument first.
- It is fetched when opened, so it needs a connection, and kept until the next
  day. It is clearly marked as not the player's own. Swiping on leads back to
  the player's own parts.
- **The band decides**, and need not open its whole archive for it.
  The owner chooses between three levels:

  | Musicians read | |
  |---|---|
  | their own parts | the default, as today |
  | **all parts of the pieces they play** | new; not the full score, and no other piece is visible |
  | the whole archive | as today |

  On `/v1` the middle level is a **new field** next to `musiciansReadArchive`.
  Turning that one from on/off into three values would break the contract
  (*Versions*). Like today's rule it applies to `/v1` and WebDAV alike;
  `/my-parts/` keeps to the player's own parts.
- **Personal annotations and licensing details are not part of it**, as with the
  open archive.
- **The device login has to be widened** for it, deliberately and no further than
  the middle level, even where the whole archive is open: a lost phone then opens
  all parts of the pieces its owner plays, and still not the archive. The band's
  setting counts for a device whatever its owner's role, so an archivist's phone
  opens no more than a musician's. The only exception is
  [the conductor's view](#the-conductors-view).

### The conductor's view

What a conductor reads depends on the piece: the full score, normally for more
complex music, or a leading part such as the 1st flugelhorn, in smaller settings
like a Frühschoppen or when there is no full score.

**Proposed**, for a later version:

- For each piece the conductor chooses the full score or any part, and the app
  remembers it. Without a choice it opens the full score if there is one. The
  rest of the app is the same: swiping, numbers, markings.
- **"I conduct this"** is recorded for a collection, and its pieces then appear in
  the sync list. It opens the scores and parts of these collections to the device
  and no others, so a lost tablet still does not open the archive.
- It is **not a part assignment**. A part counts as covered once anyone holds it,
  so the conductor's flugelhorn part would hide that no flugelhorn player has it.

Until then, a conductor who reads a leading part can have it assigned, which works
from the first version on, with that effect on the coverage report.

### Working on the archive

**Decided**, as the direction and not as a first step: the console becomes a tool
for the administrator, typically a member of the band who looks after the software.
What archivists and conductors do every day moves into the app as far as possible, perhaps as a mode of its own. This replaces the earlier
decision that the app is only for reading music.

**Proposed**

- **Two modes, strictly apart.** *Playing* stays as simple as described here, and
  *Working* appears only for people whose role has something to do there. A
  player never sees it, and nobody changes the archive from the stand by accident.
- **Step by step**, each useful by itself, starting where a phone or tablet is
  better than a PC:
  1. Before and during a rehearsal: assign a part, see the coverage, write
     instructions.
  2. The conductor plans: search the archive, build and reorder a program.
  3. The archivist files: add pieces and parts, photograph or scan sheets.
- **The server is mostly ready.** `/v1` already covers pieces, voices, files,
  collections, assignments, coverage and tags, with the same roles as the console.
- **A login of its own.** The device login must not grow into this: a lost phone
  would open the archive after all. Working asks for the account password and
  forgets the login after a while.
- **It needs a connection.** Playing works offline, working does not, so that two
  people cannot change the same thing without knowing of each other.
- **In the browser too**, for work at a PC (**decided** that it is wanted): the
  same app, built for the web and served by Lied itself, so nothing is installed
  and no CORS is needed. See *Technology* for what that takes.
- The console keeps members and settings for the system admin and the owner. The
  rest it keeps until the app has replaced it, but new everyday features go into
  the app.

### Languages

**Proposed**

- **The app** speaks German and English from the first version, following the
  device's language, and English for any other. No setting. Its texts live in
  Flutter's translation files, none in the code, so another language is another
  file.
- **The server's `/v1` stays free of languages.** It sends ids, fixed values
  (`program`, `standing`) and error types, and the app has its own words for them.
  It never shows a player the English text of an error; for one it does not know,
  it says something general and keeps the details for whoever looks for the fault.
- **What the band entered is not translated:** titles, collection names, and the
  names of the parts ("1. Flügelhorn in B").
- **The console** is English only, and its texts are written in the code.
  Once it is a tool for the administrator only, translating it matters little. The
  names of the instruments are English too, in the database; the app needs them
  translated when archivists work with it.

### Login and safety

**Proposed**

- **Players never need the console** (built, #159). They log in to the app once with
  username and account password. The app creates an app password for this device
  with it, called "Lied app", "Lied app 2" and so on, and does not keep the account
  password. An app password made in the console can be typed into the same field;
  the server's answer tells which of the two it was.
- **Nothing about the player is sent before the app knows that Lied answers** at the
  address, which it sees from the form in which Lied refuses a request without a
  login. It tries `https` first. Without it, it asks before sending the password,
  and gives up instead if the player typed `https`.
- The device holds only that app password, in the platform's key store. Losing the
  device means revoking one entry.
- **The band's QR code** carries only the address. It is the same for everyone and
  no secret, so it can hang in the rehearsal room.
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

1. Done (#156): a CI check that fails on a breaking change
   ([api-guidelines.md](api-guidelines.md#8-do-not-break-installed-apps)).
2. Done on the server (#157): `GET /v1` lists the features a server has, by name,
   without a login. The app asks at setup and once per start (#162).
3. Done (#162): CI runs login and sync of the app against the current server and
   the oldest it supports, `app/oldest_server.txt`. That is the first server with
   the list from 2.

**The app tells two kinds of features apart** (#162). Without some it cannot work
at all: the device login and a list it can sync from. If one is missing, it says
that the server is too old, sends no password, and the music on the device still
opens. Everything else it leaves out without an error where the server does not
list it. So far there is nothing of that second kind.

## Repository and releases

- **Decided:** the app lives in this repository. Server and app changes that
  belong together go into one PR, and the contract exists once. It can still be
  split off later with its history.
- **Decided** (#158): a folder `app/`, its own version number and releases, and CI
  jobs that run only when the app or the contract changes.
- The danger of a shared repository is to assume that both sides are equally
  new. They will not be; see *Versions*.

## Technology

**Decided:** Android is built and released. iOS stays a **theoretical version**
for now: nothing is done that rules it out, but it is neither tested on devices
nor released. **Decided: Flutter**, one code base for both.

| | For | Against |
|---|---|---|
| **Flutter** | one code base for Android and iOS; PDF rendering with PDFium through [pdfrx](https://pub.dev/packages/pdfrx) (MIT) | another language and toolchain (Dart) |
| **Two native apps** (Kotlin, Swift) | closest to each device | everything is built and maintained twice |
| **React Native** | one code base for both | displaying PDFs depends on native add-ons; no advantage over Flutter here |
| **Rust** (Tauri, Slint) | the server's language | least proven on phones; most work of our own for PDFs and gestures |
| **Web app (PWA)** | no store, no installation, always current | offline storage may be cleared by the browser; needs HTTPS, which many small installations lack; weakest where principle 4 matters most |

Several of these would work. What counts here: turning pages instantly, working
fully offline, one maintainer, and iOS kept possible. If iOS were given up,
Kotlin alone would be the better choice.

**Tried** on a Fairphone 4 with a throwaway app and the march book (49 PDFs, 56
pages): swiping is instant, and no empty page appeared, neither by hand nor in 52
fast turns in landscape. Preparing a page took 34 to 118 ms, so a few pages on
either side have to be kept ready. Not tried yet: a tablet with A4 pages, and long
parts.

**The same app in the browser.** The trial app was built for the web without
changing a line, and ran in Firefox: the first page after 330 ms, further ones in
26 to 33 ms, on a local PC. What differs from the installed app:

- The first visit loads about 6.4 MB (compressed), 2.5 MB of it for showing PDFs.
  Fine for people who work with it, and the reason not to use it for a public page.
- No offline library and no key store. The browser logs in with the account
  password and a session, and loads music when it is needed. The app's parts for
  storage and login therefore sit behind an interface from the beginning.
- Screens for a PC want a layout of their own: tables, keyboard, dragging in many
  files. That is the actual work, not the web build.
- Flutter fetches its engine and some fonts from Google by default. Lied has to
  serve them itself, for privacy and for bands without internet.
- CI builds the web version from the start, so that no package slips in that
  does not support it.

It does not replace the installed app for playing, for the reasons in the table.

Things to know:

- **iOS** builds need Xcode on macOS, and there is no Mac. GitHub's standard macOS
  runners are [free for public repositories](https://docs.github.com/en/billing/concepts/product-billing/github-actions),
  so CI builds the iOS version, unsigned, and shows when something breaks it
  (#158). Finding a fault that only occurs on an iPad would still need a
  Mac and an iPad.
- **Releasing on iOS** needs Apple's developer program,
  [99 USD a year](https://developer.apple.com/help/account/membership/fee-waivers/).
  Recognised nonprofit organisations can apply to have it waived. Without it an
  installed app [expires after 7 days](https://developer.apple.com/support/compare-memberships/).
- **Android** is tightening installation from outside the Play Store: apps from
  developers not registered with Google were announced to be blocked in phases
  [from September 2026](https://f-droid.org/en/2026/02/24/open-letter-opposing-developer-verification.html).
  The current state has to be checked before choosing how to distribute the app.
- Dependencies follow the licence rules in [CLAUDE.md](../CLAUDE.md), checked in
  CI against the same allowlist as the server's.

## Open questions

1. **When does iOS become real?** For example once enough players ask for it, and
   someone with a Mac helps or the fee is covered.
2. **Finding a piece:** does the number pad work outdoors, on the march?
3. **Several bands or servers** in one app: `GET /v1/me/parts` already covers
   several bands on one server. Are several servers needed?
4. **How players get the app:** Play Store, F-Droid or a download from the
   band's own Lied?
5. **Name** of the app, and with it the application id, which can never change
   once the app is released. Provisional: `io.github.pekavau.lied_app`.
6. **Other parts:** is "all parts of the pieces they play" a level archivists
   agree to? If their concern is any part reaching someone it was not assigned
   to, only assigning in advance is left.
7. **Guests:** may a substitute open other parts too? The open archive never
   widens what a guest reads, but in a rehearsal they may have to cover as well.
   Proposed: no, until someone needs it.
8. **Markings in other apps:** should Lied also offer the marked-up part as a PDF
   for those who read it elsewhere?
9. **Working at a PC:** is the app in the browser good enough for entering a whole
   march book, with many files, long tables and the keyboard? To be tried with one
   real screen before the others follow.

## Notes from real events

To be filled in. For each event:

- What held things up, and how long it took to have the right piece in front.
- Sun, rain, gloves, screen going dark, battery, phone holder.
