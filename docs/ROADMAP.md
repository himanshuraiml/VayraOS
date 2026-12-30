# VayraOS — Roadmap

> *Light. Connected. Local-First.* One native OS for laptop and mobile, built and tested in QEMU laptop mode first.

A stage is finished only when its "Finished when" test passes on a booted system. Logic that
only passes unit tests does not count.

| Stage | Build | Finished when | Status |
| :--- | :--- | :--- | :--- |
| **1. Real kernel** | Process memory, multitasking, program loader, system calls | Two separate apps run together; one crashes and the other continues | **Done** in QEMU |
| **2. Storage** | Real filesystem, folders, user library, shell | Files survive a restart and a sudden power cut | **Done** in QEMU |
| **3. Desktop** | Window server, laptop and phone layouts, Files, text editor, Terminal, Settings | Create, edit, copy and delete files using separate apps | **Done** in QEMU |
| **4. Network and security** | Internet, TLS, real encryption, login, app permissions | An HTTPS page downloads safely | **Done** in QEMU |
| **5. Sutra Link (phone and laptop)** | Secure pairing, file sharing, shared clipboard, continue an app on the other device | Works between two QEMU machines | **Done** in QEMU |
| **6. Browser and media** | Simple page reader, then a ported browser engine, sound, images | Common websites open and work | In progress: pages, pictures and search work |
| **7. Product** | App installer, updates, crash reports, one real laptop, then one real phone | A new user can install it and use it daily | In progress: runs on emulated PCs, installs from a USB stick |

## Stage 1 checklist

- [x] Kernel memory hidden from programs; private address space per process
- [x] Program (ELF) loader; programs built from `user/`
- [x] Preemptive multitasking with full register save
- [x] A crashing program is killed and cleaned up; the rest keeps running
- [x] System calls: write, exit, yield, sleep, spawn, wait, getpid, map memory, time, free memory
- [x] RAM size read from the device tree, up to 255 GiB (tested with 6 GiB), also in up to 16 separate blocks
- [x] Panic messages; checksummed desktop state with fallback
- [x] Message passing and shared memory, checked by capabilities
- [x] Kernel heap, grown on demand
- [x] Interrupt-driven disk, display, network and input; an idle desktop lets the CPU sleep
- [x] Up to 8 CPUs, started through PSCI firmware calls

### How programs share things

- A program can only use objects it holds a **capability** for: ones it created, was given at
  start, or received in a message. A copy can be restricted, never widened.
- **Endpoints** queue up to 8 messages of 5 KiB. Senders wait when the queue is full; both
  sides are told when the other end is gone. The receiving side can only be handed over at start.
- **Shared memory** is for anything larger. Everything is freed when its last holder exits.

## Stage 2 checklist

- [x] VayraFS: folders, copy-on-write, checksums on everything, all-or-nothing saves
- [x] Disk driver with flush; one program (`fsd`) owns the disk, others send it messages
- [x] User library: heap, arguments, console, files, starting programs
- [x] Shell and commands (`ls cat cp mv rm mkdir touch echo ps free df sync check uname`)
- [x] Terminal window and serial port share one real console, with Ctrl-C and scrolling
- [x] Tests replay power cuts from a log of every disk write and flush

### How files are kept safe

- Used blocks are never overwritten. New data goes to free blocks; writing one checksummed
  superblock then switches to it. A power cut leaves either the old or the new state.
- `sync` returns once everything is safe. Without it, changes are saved about half a second
  later, so a power cut can lose the last moment of work but never damages files.
- Only a blank disk (first 8 KiB all zero) is formatted. Unknown or damaged disks are left alone.

## Stage 3 checklist

- [x] The kernel only passes on keyboard and mouse input and shows a framebuffer. The desktop is a program
- [x] Window server (`wm`): move, resize, minimize, maximize, switch (Alt-Tab), dock, launcher, clipboard
- [x] Phone layout on narrow screens: home screen, one app at a time, Home / Switch / Close
- [x] Files, Editor, Terminal, Calculator, Activity and Settings, each a separate program
- [x] Theme and documents are normal files (`/System/settings`, `/Documents`)
- [x] The first version's desktop disk is only read: its note and theme are taken over once
- [x] Tests use the real keyboard and mouse path, and apps that crash, hang and send false messages

### How windows work

- An app draws into its own memory and shares the finished picture with `wm`, which puts all
  windows together. Only the parts that changed are drawn again.
- `wm` never waits for an app. One that does not react to Close within two seconds is ended.
- If an app crashes, only its window goes away. If `wm` ends, the open apps end too and
  unsaved text is lost; `init` then starts `wm` again.
- Files are saved under a temporary name and then renamed, so a power cut leaves the old or
  the new content.
- `user/src/ui.rs` is the toolkit for new apps; `user/src/bin/calc.rs` is a small example.

## Stage 4 checklist

- [x] Network server (`netd`): address by DHCP and from IPv6 routers, names, up to 10 TCP connections; the only user of the network card
- [x] HTTP and HTTPS downloads: `get URL [FILE]` in the shell; `net` shows the connection
- [x] Random numbers from the hardware source; without one there is no network and no encryption
- [x] New disks are encrypted; a password protects the disk, the desktop and the serial port
- [x] Lock screen, at the start and with Windows key + L
- [x] Files and Internet can be allowed for each app in Settings
- [x] The made-up "encryption" and "signatures" of the prototype are gone
- [x] Tests use servers that cheat: wrong, expired and unknown certificates, changed and cut off data

### How the network is kept safe

- TLS 1.2 and 1.3 come from `rustls` and `ring`, TCP/IP from `smoltcp`: no home-made cryptography.
- Encryption happens inside the app that downloads, so `netd` never sees the content.
- With IPv6 every computer can be reached from the whole world. So `netd` drops everything that begins a
  connection from outside, or could hide that. The second half of the addresses is random and new after every
  start, so it does not tell which computer this is.
- If a name has addresses of both kinds, IPv6 is tried first, and IPv4 as well if there is no answer after a
  quarter of a second. What routers say is read in `hal/src/ipv6.rs`.
- `get` saves under a temporary name. The file appears under its own name only once it is complete.
- A secure address never leads to one that is not secure. Plain `http` works, with a warning.

### How files are kept secret

- The disk is encrypted with AES-256-XTS and a random key. The key is stored next to the data:
  as it is while there is no password, else locked with the password (Argon2id, 19 MiB).
- So without a password the encryption protects nothing. Setting one takes effect at once.
- A forgotten password cannot be recovered.
- This protects a machine that is switched off. While it is only locked, the key is in memory.
- Every pointer of the filesystem carries a tag of the block it leads to (keyed BLAKE2b, 80 bits), up
  to the superblock. What somebody without the password changed on the disk is noticed and never used,
  even if older blocks are put back. That tags are needed is sealed together with the key, so they
  cannot be turned off. Disks from before get their tags at the first start, all at once.

- If `fsd` stops, `init` starts another one that goes on: with the same clients and grants, without asking
  for the password again, and with every change that was confirmed. These are kept in memory that
  only the two have. Changes that make it stop again are given up, with a message.

### How apps are limited

- `wm` gives each app capabilities for only the files and the network that Settings allows.
  `fsd` checks every request; an app cannot name a file outside of what it was given.
- Each app has its own label at `fsd` and `netd`. When Settings changes what an app may use, that counts at
  once for those that run and what they started; connections that are not allowed any more end. A file
  that was chosen for an app (an upload in the Browser) stays readable for it.
- Files opened from Files are added for that one start. `/System` can be changed only by Settings.
- A program started from Terminal may do what Terminal may. The serial port has full access.

## Stage 5 checklist

- [x] Pairing in Settings, Sutra Link: one device shows a code of six digits, the other enters it
- [x] The devices find each other in the network and connect by themselves, also after a restart
- [x] Files: "Send" copies a file to `Documents/Received` on the other device
- [x] Shared clipboard for text, with a switch to turn it off
- [x] Editor and Calculator: "Continue" in the bar (or Windows key + C) goes on with the open text
      or calculation on the other device
- [x] `link` command on the serial port; `scripts/run.sh` can run laptop and phone at once
- [x] Tests with two and three machines: wrong codes, strangers, damaged data, a cut cable, a full
      disk, a locked disk

### How the link is kept safe

- The protocols are SPAKE2 (pairing) and Noise (`XXpsk0`, then `IK`) from the crates `spake2` and
  `snow`. The crate `link/` puts them together. Neither crate had a formal security audit.
- A code is good for one guess: after a wrong one the device shows another, and after five it stops.
- After pairing, a device answers only the key of its partner. Beacons that help to find it
  tell others that there is a VayraOS device, but not which one. The name is visible only while a
  code is shown.
- `linkd` is the only program that can be reached from the network. It can use two folders:
  `/Documents` and `/System/private`, where its key is. No app can read that folder, not even one
  that may use all files. While the disk is locked, the key is, too.
- Only Files may send, only Settings may pair. An app's state leaves the device only after a click
  on "Continue".

## Stage 6 checklist

- [x] Browser app: address bar that also searches, Back, Forward, Reload, Stop, laptop and phone layout
- [x] Page engine of our own (`web/`): HTML, a useful part of CSS (floats, flex, simple grids, tables,
      media queries, variables), links, PNG and JPEG pictures, compressed pages
- [x] Forms that ask for something, such as a search
- [x] "Continue" opens the page on the other device at the same place
- [x] Tests with a local site, a server that nobody vouches for, and hostile pages and pictures
- [x] Sound: a driver for the sound card, a server that mixes what programs play (`soundd`), volume in
      Settings and with the volume keys, the app Music and the command `play` for MP3, AAC, FLAC, OGG, Opus and WAV files, with
      title, artist and picture
- [x] Logging in to websites: cookies and forms that send data. You stay logged in after a restart if the
      site wants that; the start page lists the sites and logs out of all of them
- [x] Scripts (JavaScript) with QuickJS-ng, in a program without access to files. Sites made with React,
      Vue, Svelte, Angular, Lit and jQuery work. Scripts can be switched off on the start page

- [x] Pages that nobody sees take no memory: they sleep, and come back at the same place
- [x] Tabs in the Browser
- [x] Bookmarks, history, search in a page, and selecting and copying its text
- [x] Downloads, and files that are sent with a form
- [x] Saved passwords; tabs can be moved, and are there again when the Browser is opened
- [x] Hindi on web pages
- [x] WebP, GIF and SVG pictures, drawings in pages, and pictures behind elements
- [x] Elements placed by hand (`position`, `z-index`), also those that stay in the window, and grids with
      named areas

- [x] Files with tabs, two folders side by side, lists, icons and columns, a preview, search and a trash
- [x] QEMU's hardware acceleration on Macs with an Apple processor
- [x] Servers that stop are started again (`netd`, `soundd`, `linkd`)
- [x] Programs give memory back before they end, and can have several threads
- [x] Shell with pipes, redirection, patterns, history, completion, variables, aliases and scripts
- [x] Terminal and Editor with tabs; selecting and copying in Terminal, finding, replacing and colors in Editor
- [x] Pictures (PNG, JPEG, WebP, GIF, SVG, BMP), with cropping and saving, and Archive (zip, 7z, rar, tar, tar.gz), opened from Files
- [x] Videos: films in AV1, VP8 and VP9 with subtitles, also on the whole screen
- [x] PDF: opens PDFs from Files; scrolling, zoom, turning, going to a page, passwords, finding and copying text, links, filling and saving forms, printing
- [x] Notifications that can be read later, and the last texts of the clipboard
- [x] Frosted desktop shell: menu bar with logo menu and status icons, Control Centre (Ethernet, Sutra Link, Focus, dark mode, night light, brightness, sound), Spotlight + Launchpad launcher, rounded shadowed windows, monthly calendar and frosted notices
- [x] Latin, Greek, Cyrillic and Devanagari letters in all apps
- [x] Icons, wallpapers, cursors and logo of the Sutra brand kit
- [x] Settings with its pages in groups, a search, and a list of its own on the phone

### Look and Settings

- `scripts/bake_kit` turns `design/sutra-brand-kit` into `user/kit/kit.bin`, which is shared by all
  programs. Run it after changing the kit: `cd scripts/bake_kit && cargo run --release`. Icons that the kit
  does not have, such as the one of Calculator, are in `scripts/bake_kit/icons` in the same style.
- Each theme has its wallpaper. Another one can be chosen, and then stays when the theme changes. Own
  pictures cannot be used as a wallpaper yet. With too little memory there is one color instead.
- Apps say where the mouse should look different (text, links); `wm` does so at the edges of windows, while
  moving them, and for apps that do not answer.
- In Settings, Ctrl+F searches, Up and Down go through the pages, Esc goes back.
- `init` shows the boot splash of the kit, with the name VayraOS, from its first moment until the desktop
  draws over it: for at least one second (`SHOWN_MS` in `user/src/splash.rs`), because starting can take
  less than 0.2 s. The shell on the serial port does not wait for that.

### Files

- What is deleted goes to the trash (`/.Trash`), and "Restore" puts it back into its folder. Shift+Delete
  deletes at once. The trash is never emptied by itself, so it takes space until then.
- F3 shows two folders, Ctrl+F searches, Ctrl+D pins a folder, Ctrl+T opens a tab, F2 renames, and a
  letter goes to the next name that begins with it.
- Pictures open in Pictures, zip, 7z, rar and tar files in Archive, which unpacks into a new folder next to them
  and asks for a password if it needs one.
  "Zip" packs what is selected.
- Files cannot be dragged with the mouse yet, and pictures have no preview.

### Shell and Terminal

- `help` lists the commands. `a | b`, `>`, `>>`, `<`, `*`, `?`, `$NAME`, `if`, `while` and `for` work as in
  other shells, also in pipes and with files, as in `while read LINE; do ...; done < FILE`.
  `/Documents/.profile` runs first, for aliases and variables.
- `a &` runs `a` in the background, without input. `jobs` lists what runs there, `wait` waits for it, `fg`
  brings it back to the front and `kill 1` ends job 1 with all that it has started. Jobs go on when the
  shell ends; Activity shows them. There are no functions and no `( )` or `{ }`, and Ctrl+Z does nothing.
- `zip`, `unzip` and `tar` pack and unpack; `unzip` also opens 7z, and asks for passwords. Nothing is replaced unless asked, except by `tar`, as ever.
- `notify TEXT` shows a notification, for example at the end of a long script.
- In Terminal, Ctrl+C copies if something is selected, and otherwise stops the program. Ctrl+Shift+T opens a tab.

### Keyboards

- Settings, Date & Time has English for the US, the UK and India, Hindi (InScript), German, French and
  Spanish, and a second keyboard. Super+Space or the sign in the bar changes between the two; with Hindi
  the second one is English unless something else is chosen.
- On the Hindi keyboard, right Alt types what an English one does. Shortcuts such as Ctrl+C work on all.
- On the lock screen it does not matter which keyboard is chosen: the password is tried on each.
- On a phone a keyboard appears when something can be typed, and goes when a real one is used. Shift, Ctrl
  and Alt count for the next key; Shift twice stays. On a laptop Super+K shows it.
- The tables are in `hal/src/keyboard.rs`.

### Notifications and clipboard

- The bell in the bar or Super+N shows the last 50 notifications, Super+V the last 20 texts that were copied;
  Enter pastes one. Both are only kept in memory. Apps still read the clipboard only while they have the
  keyboard, and never the older texts.

### Servers

- `init` starts a server again when it ends, after 0.1 seconds and then after longer and longer times.
  It gives up if the server keeps ending. `service` in the console on the serial port shows how they are, and
  `service restart NAME` starts one again.

### Tabs of the Browser

- The row of tabs appears with the second tab. "+" or Ctrl+T opens one, "x" or Ctrl+W closes it,
  Ctrl+Shift+T opens it again. Ctrl+Tab and Ctrl+1 to 9 go to another one.
- Links that ask for a new window open a tab in front, Ctrl and a click opens one behind. Scripts may open
  one tab for each click or key of the user, never without.
- At most 20 tabs in a window, and about 6 of them awake.
- Dragging a tab moves it, and so do Ctrl+Shift+PageUp and PageDown.
- The first window brings back its tabs when it is opened again. Closing every tab leaves nothing to
  bring back. After a crash they come back asleep, so that a bad page cannot do it again.

### Every day with the Browser

- The star or Ctrl+D keeps a page as a bookmark, Ctrl+H shows the history. Both are pages of the Browser
  itself, where entries can be deleted.
- Ctrl+F finds text in a page. The mouse selects text in windows that are at least 560 pixels wide; in
  narrower ones it moves the page. Ctrl+C copies, Ctrl+A selects everything.
- What cannot be shown, or what a site sends to be saved, goes to `/Documents/Downloads`: at most 4 at once,
  and never over another file. That folder is the only one the Browser may write to.
- A form that wants a file opens Files, where the user chooses one. The Browser can then read this file and
  no other. A page never learns its folder.
- The Browser offers to keep a password after a login. It fills in only after a click, and only on the very
  same site. Passwords are kept in its private folder, and only on encrypted disks.

### Memory of pages

- A Browser window that is minimized or fully covered for 5 minutes sleeps: its programs end, and only
  about 150 KiB are left. With little free memory it takes 10 seconds. When the window is seen again, its
  page is loaded anew, at the same place and with the pages before it.
- A tab that is not shown sleeps after the same time. Its title in the row is then grey. If a window
  sleeps, only the tab that is shown is loaded when it wakes.
- A page stays awake while it loads something, if the user wrote something in the page or the address bar, or
  if the page is the answer to a form.
- `sleep_after=60` in `/System/settings` changes the time, in seconds, from the next start on.
- The scripts of one page may use up to 448 MiB, but at most half of what is free.

### How the Browser is kept safe

- Every download runs in a program of its own (`webload`) without files, windows or the link. What it
  sends to the Browser is checked again. Pages, pictures, nesting and numbers of elements have limits.
- Pages are HTTPS unless the user says otherwise; "Not secure" is shown for the others. A server
  that nobody trustworthy vouches for is refused. Secure pages load no parts without encryption.
- `webload` talks to one server only. If that sends it elsewhere, the Browser checks the new address and
  starts another `webload`. So the address bar never depends on what a page has sent.
- Cookies are kept in the encrypted private folder of the Browser, which no other app can open. Only the
  site that set a cookie gets it back; pictures and styles from other sites get none and can set none.
- The list of endings under which anyone can have a site (`hal/src/suffixes.txt`, from publicsuffix.org,
  Mozilla Public License 2.0) stops a site from setting cookies for others. `scripts/public_suffixes.py`
  renews it.
- A connection that stays open (`websock`) and each sound (`websound`) have a program of their own, too, without
  files or windows. The Browser decides which address they may have. Pictures that scripts draw are drawn in
  `webscript`; one that holds something of another site cannot be read, unless that site allows it.
- `Content-Security-Policy` is checked in the Browser, not only in the program of the page. Before a script asks
  another site for something unusual, the Browser asks that site whether it may (CORS preflight), every time.
- A page within another has its own programs. If it is of another site than one around it, it gets no
  cookies and nothing that was kept, and may set none. `X-Frame-Options` and `frame-ancestors` count. It can lead
  the whole tab elsewhere, or open one, only after a click in it.
- Nothing is heard before the user has clicked or typed in the page.
- What is typed into a form on a secure page is never sent to an address that is not secure.
- The scripts of a page run in a program of their own (`webscript`) without files, windows or network.
  It can only ask the Browser, which checks everything it says like something from a stranger, and
  never waits for it: a stuck page can always be left. One script may run for 10 seconds.
- Scripts can read answers of their own site only, or of others that allow it. They cannot see cookies
  that a site keeps from them (`HttpOnly`). What a site stores (`localStorage`) is kept for that site
  alone, in the private folder of the Browser; "Log out everywhere" deletes it.
- If there is too little memory, the page is shown as it came, without its scripts.

### Programs in C

- `clib/` is a very small C library for free C code: memory, text and mathematics, and no way to files, windows
  or the network. The script engine, the readers for `rar` and the decoders for films and Opus use it.
- `rar/` holds the two readers for `rar` of libarchive 3.8.12 (`libarchive/`, unchanged, BSD licence). `c/bridge.c`
  stands in for the rest of it, and `c/rar4.c` and `c/rar5.c` compare a checksum that they forget.
- The reader runs in a program of its own (`unrar`) that can only ask for the bytes of the archive. What it
  answers is checked by the program that asked: names, sizes and order.
- `video/` holds the decoders for films, unchanged and without what makes films: dav1d 1.6.0 for AV1 (`dav1d/`) and
  libvpx 1.17.0 for VP8 and VP9 (`libvpx/`), both BSD licence. Their fast code for ARM is used; on PCs it is
  only C. `scripts/vpx_headers.py` copies libvpx and writes the headers that its own build would make.
  H.264 is decoded by `rust_h264` 0.6.1, H.265 by `rust_h265` 0.5.0 (`h265/`, its README says what we changed), both in Rust
  and under the MIT licence. `VAYRA_WITHOUT="h264 h265" scripts/run.sh` builds a system without them.
- Our own code finds the packets in WebM and MP4 files (`media/src/webm.rs`, `mp4.rs`). `websound`, started by
  the Browser, loads the file and plays the sound; `decoder`, started by `websound` or Videos, gets packets and gives
  pictures, and can do nothing else. The sound is the clock, and pictures that come too late are left out
  (`user/src/movie.rs`). Without sound a film has its own clock.
- `opus/` holds the decoder of libopus 1.6.1 (`libopus/`, unchanged, BSD licence, without what makes such sound),
  in plain C. It runs in `decoder` as well, also for Music and `play`; our own code takes the packets out of OGG
  and WebM files (`media/src/opus.rs`).

### PDF

`pdf` shows the pages, `pdfread` reads the file and draws them (`user/src/pdf.rs` is what they say to each other). Only
`pdfread` contains the renderer (`pdf/`, made of the crates `hayro`; the README there says what we changed), and it
may use nothing: no files, no network, no windows. A page that takes longer than 20 s or ends the reader is given up,
and the others go on. A page that needs too much memory is drawn smaller and stretched.

You can find and copy text across pages, follow links (Alt+Left goes back; addresses in the web are shown first and
opened in the Browser), fill in forms and save them (the changes are added to the end of the file), and print with
Ctrl+P. Forms in signed files and in files with a password cannot be filled in, and scripts in PDFs never run, so forms
do not calculate. `print` sends the pages as pictures to a printer in the network (IPP; PWG Raster or Apple Raster),
whose address must be typed in: it does not search for printers, and there is no USB printing. It was tried with Apple's
printer simulator, not yet with a real printer. Letters of fonts that are not in the file are missing if they are Chinese, Japanese, Russian or the like.
Colours are not corrected by profiles, apart from CMYK.

### Videos

- Shows films from Documents and those opened in Files, also on the whole screen (F, or a double click). Space
  pauses, left and right go 10 seconds (with Shift 60), up and down change the volume, M turns the sound off, N
  and P go to the next and previous film, S hides the subtitles, Esc goes back.
- Subtitles come from a file next to the film with the same name (`.srt` or `.vtt`).
- An app asks the window server for the whole screen (`request::FULL`). The user always gets out: the Super key,
  Alt+Tab and every new window end it.

### Scripts

- `script/` holds the engine QuickJS-ng 0.19.0 (`quickjs/`, unchanged, MIT licence), and `src/dom.js`: the objects of a page (elements, events, timers, `fetch`, `Intl`...).
- `webscript` gets a copy of the page and sends it back when scripts have changed it; the Browser draws
  it. What a page writes to its console is shown on the serial port as `[page] ...`.

### Pictures

- `picture/` reads GIF, WebP and SVG. The decoder for WebP comes from the project `image-webp` (MIT or
  Apache-2.0), changed to need no operating system; the rest is ours. Its tests compare with the original tools.
- Drawings (SVG) are drawn in the size in which they are shown. Text, filters, masks and patterns in them are
  left out. Films in WebP show their first picture; GIF films move in Pictures but not in the Browser.
- Pictures never changes a file: what was cropped or turned is saved as a new PNG file next to it.

### Sound

- Each program shares one second of memory with `soundd`, which checks every number in it. The device
  is off while nothing plays. Apps can play without asking, but only the desktop changes the volume.
- `media/` reads files in small parts, so a long song needs no more memory than a short one. MP3 is
  decoded by the crate `nanomp3`, which has no unsafe code; FLAC by `media/src/flac.rs`.
- PCs have a controller for sound that is the same for all makers ("HD Audio", `kernel/src/arch/x86_64/sound.rs`), and
  behind it a chip that every maker builds differently. `hal/src/hda.rs` asks the chip what it has, looks for the
  ways to loudspeakers and headphones, and switches them on. While headphones are plugged in, the speakers are off.

### Fonts

- Windows and menus use Liberation Sans, too: `scripts/bake_font` draws its letters into
  `user/src/gfx/aa_font.rs`. The Terminal and the Editor use DejaVu Sans Mono. Other letters are drawn
  when they are needed (`user/src/gfx/fonts.rs`); Hindi comes from Noto Sans Devanagari.
- Web pages use Liberation Sans and Mono (SIL Open Font License) and DejaVu Sans. The licences are
  in `user/fonts/`.

## Stage 7 checklist

- [x] The kernel runs on Intel and AMD processors, started by UEFI (own loader in `loader/`). The ARM
  version for phones stays; both are tested
- [x] SATA drives (AHCI), the screen of the firmware, PS/2 and USB keyboards and mice, Intel network cards
- [x] Shutting down and restarting; what went wrong with the kernel is shown on the screen
- [x] USB stick (`scripts/stick.sh`): try VayraOS, or install it on a drive
- [x] Questions of the first start: place and keyboard, names and password, look, internet and privacy
- [x] Two copies of the system; a new one that does not start three times is given up for the old one
- [x] Foundation for system updates (`sysd`, signed manifests, `sysupdate` on the serial console, marking a copy as working after 30 s)
- [x] Online updates from Settings > System > Software Update
- [ ] Crash reports
- [ ] The first real laptop
- [ ] App installer

### How VayraOS is installed

- With the word `live` in its options (on the stick) the kernel keeps files in memory only. It hands whole
  drives to `init`, which gives them to the window server, and that only to `setup`.
- Nobody but the user chooses the drive, and nothing is written before the word ERASE was typed.
- The drive gets four partitions: 64 MiB for the loader and its options, two of 256 MiB for copies of the
  system, and the rest for the encrypted files. The old list of partitions is erased first and the new
  one is written last, after everything was read back: a drive that was cut off starts nothing.
- Each copy begins with a page about it: number, checksum, attempts left, and whether it ever worked. The
  loader takes the newest that works or has attempts left, and passes over damaged ones.
- The partition for files has the number of the drive, which is also in the options. So a second drive
  with VayraOS in the same computer is not mixed up with it.
- The chosen keyboard is in the encrypted settings. The lock screen tries what was typed on each
  keyboard, so a password with `#` or `"` works before that is known.

### How updates work

- Only `sysd` can touch the two system copies (no files, no network). Only `updated` downloads
  updates over the internet; it gets outgoing network access and `sysd`'s `ADMIN` label, and no
  files, windows, disks or power control. Even if `updated` is taken over by what it downloads,
  the worst it can do is install a correctly signed newer system, and it cannot restart the computer.
- The base URL comes from `VAYRA_UPDATE_URL` at build time (default GitHub Releases). Manifests
  are read from `{base}/latest/download/vayraos-x86_64.manifest` and images from
  `{base}/download/v{version}/vayraos-x86_64.image` only after Ed25519 signature verification
  (shared in `user/src/system.rs` by both `sysd` and `updated`). Version names in URLs accept only
  letters, digits, `.`, `-` and `_`.
- Redirects use `http::follow` (limited, never from HTTPS to HTTP) and stay on the base host and
  port (or GitHub's HTTPS `*.githubusercontent.com` asset hosts). Plain HTTP is accepted only when
  `VAYRA_UPDATE_URL` itself is HTTP. No cookies or identifying headers are sent.
- Manifests are bounded to `MAX_MANIFEST_LEN`; images must match `image_len` exactly, stream to
  `sysd` in parts (never whole in memory), and are checked again with SHA-256 after reading back
  from disk. Broken connections retry a few times with growing pauses.
- `updated` checks 5 minutes after startup and then every 24 hours (when turned on), skipping a
  release number that was already given up unless a higher one appears or the user asks, and
  waiting while the running copy is still being tried. Settings > System > Software Update talks
  to `updated` through a restricted label and persists both switches in `/System/settings`.
  "Restart now" uses the desktop's normal restart, which asks open apps to save work first.
- Notifications announce an available update, a ready update, and (once after rebooting into a
  higher `VAYRA_NUMBER`) `"VayraOS was updated to X"`.

Known update limits: PCs with two system copies only (not ARM or USB stick); requires
`VAYRA_UPDATE_KEY` built in; HTTPS needs a reasonably right clock; downloads the full image (no
delta updates); retries start over after a broken download; the given-up copy header only stores
its release number (not its version text); no crash reports yet.

## Known limits

- PC: UEFI only, "Secure Boot" must be off. No NVMe drives, no Wi-Fi, no Realtek network cards. USB
  hubs, USB drives and USB 2 controllers without xHCI are not used. A drive in RAID mode is not seen.
  Old Intel processors are not protected against Meltdown.
- Sound on PCs was only heard in QEMU so far. Some laptops need secret settings for their chip, or have speakers that
  are not connected in the usual way (SoundWire, I2S), and stay silent. No sound over HDMI, USB or Bluetooth, and no microphone.
- An installation takes the whole drive; there is no way to keep another system on it.
- Summer time is not added by itself, and the clock of the computer is taken as world time (UTC). Windows
  keeps local time there, so the clock may be wrong by the time zone.

- Films: AV1, VP8, VP9, H.264 and H.265 in WebM or MP4. Patents cover H.264 and H.265: read `docs/CODECS.md` before a
  system with them is given away or sold. No H.264 with full colours (4:4:4). Films in pages cannot fill the screen.
- Videos: subtitles that are inside of a film are not shown, and there is no choice between several sounds, no
  other speed and no list of films to play one after the other. There is one window.
- Browser: no AVIF pictures. Of colours that flow into each other, only the first is shown behind
  elements. `overflow: hidden` and `clip` cut at a rectangle (not rounded corners), and `auto` and
  `scroll` do not cut because elements cannot scroll inside.
- Scripts: no workers, `EventSource`, WebGL or Web Audio. Questions of a page (`confirm`) are answered
  with no. Dates and numbers are written in English. `:focus` and `:active` never apply, and on pages that take
  long to arrange `:hover` does not either. Of the headers of an answer, scripts see only the kind of its content.
- Canvas: no filters or `letterSpacing`, about 30 pictures a second, and no touch events or held keys.
- Sound and films in pages: MP3, AAC, FLAC, OGG Vorbis, Opus and WAV; also films that
  a page puts together from pieces (`MediaSource`, as YouTube and DASH players do). No HLS, no protected films (DRM),
  no other speed, and texts of subtitles are not shown. At most 6 for each page. A film starts only after a click.
- YouTube: search, pages and films work, but its server stops sending a film after about 45 seconds, because it wants a
  proof that the browser is one it knows. We do not imitate one. Films in H.264 were tried with files of
  PeerTube, whole and in pieces. The page of PeerTube itself stays empty, and that of Dailymotion was not tried again. Vimeo and others
  ask for a proof against robots at times, and their protected films (DRM) cannot be played. `indexedDB` is there, but says that it has no database.
- Pages within pages (`<iframe>`): at most 8 in a page and 16 in all tabs, three deep. Pages can only write to each
  other (`postMessage`), also if they are of the same site; no `MessagePort` can be sent. What they keep
  (`localStorage`) is lost with them. With `sandbox`, scripts run only if it says both `allow-scripts` and
  `allow-same-origin`, and new tabs are opened only with `allow-popups-to-escape-sandbox`. Text in them is not found with Ctrl+F, and passwords in them are not offered.
- `Content-Security-Policy`: `style` attributes and `<style>` are not checked, `sandbox` in it and reports are ignored. Checks against robots (Cloudflare, for example) do not let us in.
- Large sites need more memory with scripts: with 128 MB some are shown without them. `scripts/run.sh`
  gives the machine 4 GB. They are slow in QEMU.
- What a page keeps only in its memory, such as a game, is lost when it sleeps. Only the tabs
  of the first window are kept when it is closed.
- No passkeys, and no passwords kept on disks without encryption. A form can send one file for each field,
  and scripts cannot look into a chosen file, so sites that send files with scripts do not work yet.
- Chinese, Arabic and emoji are missing everywhere.

- Music plays no ALAC files, and "high efficiency" AAC files without their highest tones. There is no
  recording. Lengths of some MP3 and AAC files are estimates. The codes of AAC
  (`media/src/aac_codes.rs`) come from Symphonia, Mozilla Public License 2.0.
- A device has one partner. Both must be in the same local network; there is no Bluetooth.
- "Continue" copies the work: later changes are not kept the same on both devices. An open file is
  saved as a new one there. Contents above 1 MiB cannot go on, and are not shared by the clipboard.
- One file or folder is sent at a time. A transfer that was cut off goes on where it was within ten minutes, but
  starts from the beginning if the receiving device was restarted.
- IPv6 needs a router that lets computers make their own addresses; there is no DHCPv6. Packets that are too
  large for a part of the way are not made smaller, and nobody checks whether an address is taken (they are
  random, 62 bits long). The link between two devices uses IPv4.
- Connections end when `netd` is started again.
- Disks from Stage 3 keep working but are not encrypted and cannot have a password.
- Changes to the disk are noticed only if there is a password, and not if the *whole* disk is put back as it
  was at an earlier time: that needs a chip that remembers.

- The keyboard on the screen takes one finger at a time and suggests no words. In QEMU the mouse is the finger.
- Keyboards: English, Hindi, German, French and Spanish. Other languages can be pasted but not typed.
- Without a Mac with an Apple processor, QEMU emulates every instruction, which is slow.
- Archives in 7z or rar or with a password can be opened, but not made. Of rar, those with a password cannot be
  opened, nor old ones (before version 5) that are packed as one ("solid"). Links in them are left out, and very
  old names keep only their plain English letters.
- One user. There are no separate accounts.
- One lock guards the lists of the kernel (programs, messages, capabilities). What takes long is done without it:
  emptying memory, loading and clearing away programs, printing, random numbers; asking for the time needs
  no lock at all. Many programs that only send messages still wait for each other.
- Programs use at most 13 GiB each. One with more than 512 MiB must leave an eighth of all memory to the others.
- Memory that a device tree marks as reserved (`/reserved-memory`) is not left out yet; real ARM devices need that.

## Test

```bash
brew install qemu openssl    # once; rustup reads the rest from rust-toolchain.toml
cargo test                                                    # portable logic, on the host
python3 scripts/boot_test.py                                  # boots the real kernel in QEMU
python3 scripts/boot_test.py power-cut files                  # only some of the tests
scripts/run.sh                                                # starts VayraOS in a window (MEMORY=512M for less)
LAYOUT=phone scripts/run.sh                                   # the phone, also next to the laptop
MACHINE=pc python3 scripts/boot_test.py                       # the version for Intel and AMD (emulated)
scripts/run_pc.sh stick                                       # an emulated PC that starts from the USB stick
scripts/run_pc.sh                                             # the same PC, from its drive after installing
scripts/stick.sh                                              # the image for a real USB stick
```

---

# Historical milestones

The table below predates this roadmap. "Done" there means a logic prototype, not a finished feature.
"Distributed Soft Bus" was the working name of Sutra Link.

| Milestone | Scope | Exit Criteria |
| :--- | :--- | :--- |
| **M0 — Foundation** *(Done)* | Architecture spec, workspace (`abi`, `hal`, `kernel`), capability/power/AI & **Distributed Soft Bus** descriptors, microkernel skeleton | `cargo test` passes on host; architecture aligned with mobile + laptop native OS |
| **M1 — First Boot (QEMU)** *(Done)* | `aarch64` boot stub (`EL2→EL1`, `CPACR_EL1` FP/SIMD, `DTB` preserved), PL011 UART formatting, `VBAR_EL1` fault diagnostics, `no_std` DTB RAM parser, guarded frame allocator | **Live QEMU boot verified** (`kernel_end=0x40094000`, `free_frames_tracked=4095`, clean `WFI` halt loop) |
| **M2 — Tickless Core & IPC** *(Done — MMU paging next)* | `ARM Generic Timer` (`CNTFRQ_EL0`/`CNTVCT_EL0`/`CNTV_CVAL_EL0`), fixed-size `CapabilityTable` with attenuation & revocation, zero-copy `IpcRing` | **11/11 host tests pass** & **live QEMU verified** (`freq=62500000Hz`, timer disarmed, `AiDaemon` received zero-copy msg `0xa101`) |
| **M3 — Energy-Aware Scheduler** *(Done)* | Shared `hal::scheduler::EnergyScheduler`, safe-point freezing, per-task wakeup budgets, deterministic UI priority (`Foreground` first) | **14/14 host tests pass** & **live QEMU verified** (`BatterySaver=1` vs `Performance=20` wakeups, `safe_point_freeze=OK`) |
| **M4 — Distributed Soft Bus & AI Daemon** *(Done)* | `hal::softbus::SoftBusRouter` (`BleWake` → `WifiDirectSession`, epoch revocation, local fallback) + `hal::ai_daemon::AiDaemon` (sleep-on-idle, memory eviction, thermal step-down) | **17/17 host tests pass** & **live QEMU verified** (`phone->laptop_npu=OK`, `disconnect_fallback=OK`, `epoch_revoke=OK`, `ai_sleep_on_idle=OK`) |
| **M5 — Native Declarative UI & Apps** *(Done)* | `hal::ui` single-codebase adaptive layout (`SingleTaskTouch` / `SplitPane` / `MultiWindow`) + capability-gated `handoff_app` | **19/19 host tests pass** & **live QEMU verified** (`adaptive_handoff(Phone:1pane->Laptop:3pane)=OK`) |
