<p align="center">
  <img src="brand/dist/macos/AppIcon-Split.png" width="160" alt="Rune Explorer icon">
</p>

# Rune Explorer

A fast native file manager for macOS and Linux, rewritten in Blood (v0.6.0).

## Build and run

```sh
# Blood (v0.6.0, macOS & Linux)
blood build app -o target/blood-release/rune-explorer
./target/blood-release/rune-explorer [PATH]   # opens PATH, or your home folder
blood test app --all-reaching

# Legacy Rust / Rune (v0.5.0, macOS)
cargo build --release
./target/release/rune-explorer [PATH]
scripts/bundle.sh [--install]                 # target/Rune Explorer.app, signed; --install copies it to ~/Applications
scripts/release.sh                            # the .dmg people download from the site
```

To release a version: set it in `Cargo.toml`, run `scripts/release.sh` (needs
[uv](https://docs.astral.sh/uv/)), and change the version in `site/public/explorer/index.html` in
the same commit. `packaging/disk-image/` holds the layout and the picture people see when they open
the `.dmg`.

**Keys** follow Finder. ⌘K opens the command palette: every command with its shortcut, fuzzy
matched as you type, ↑/↓ and Return to run, Escape to close. In the list: ↑/↓, Home/End select;
type a name's first letters to jump to it; ⇧Return, ⌘↓ or ⌘O opens; ⌘↑ goes to the enclosing
folder; ⌘[ / ⌘] (or ⌘← / ⌘→) go back and forward; ⇧⌘. shows hidden files; ⌥⌘C copies the
selected items' paths. ⇧⌘C/H/D/O/A/U and ⌥⌘L go to Computer, Home, Desktop, Documents,
Applications, Utilities and Downloads. Double-click opens; files open in their default app, folders
and symlinks to folders open in place.

**Tabs and Split.** ⌘T opens a Tab at the current folder, ⌘W closes it (on the last Tab it closes
the window; the Dock icon brings it back), ⌃Tab / ⌃⇧Tab or ⇧⌘] / ⇧⌘[ cycle, ⌘1…⌘8 pick a Tab and
⌘9 the last one. ⌘\ splits the Tab into two Panes side by side, each with its own folder and
back/forward history; ⌥⌘← / ⌥⌘→ or a click choose which Pane the keyboard drives (its border
lights up). Unsplitting keeps that Pane.

**Preview Panel.** ⇧⌘P shows or hides a panel on the right with the focused Pane's selected item:
images, PDF pages, text and code with highlighting, Markdown, audio and video are drawn by Rune;
everything else goes through an embedded QuickLook view. Size, dates and kind show for all.

**Quick Look.** Space shows the selected item over the list for a moment, ↑/↓ move to the next one
and Space or Escape close it. It leaves the Preview Panel as it was.

**File operations.** ⌘C, ⌘X and ⌘V copy, cut and paste files, to and from Finder too; ⌥⌘V moves
what ⌘C copied. ⌘D duplicates, ⇧⌘N makes a folder and opens its name, Return renames. ⌫ moves the
selection to the Trash. **⌘⌫ deletes outright**, unlike in Finder, after a confirmation; its
*Don't ask again* can be undone in Settings.
⌘Z and ⇧⌘Z undo and redo every operation since the app opened, except outright deletes; an item something
else has changed since is left alone, and the title bar says so.

Copies and moves run in the background, with a line each at the bottom of the window once they
take more than a moment; ⌘. stops them all. When a name is already taken, only that operation
waits: Return keeps both, R replaces (the old item goes to the Trash), S skips, M merges two
folders, A applies the answer to the rest.

Return on several items renames them all: what to find in each name, what to put in its place, and
a pattern where `{name}` is the name so far and `{n}` counts from 1. Extensions stay. Every new name
shows before anything changes, names that can't be used say why, and one ⌘Z brings them all back.

*Compress* and *Extract* are in the File menu and the command palette. The ZIP, or what comes out of
one, goes beside the original under a free name, and ⌘Z moves it to the Trash. An archive with paths
that lead outside its folder, links, special files, a password, or far more data than its size can
explain is refused whole. A ZIP made here leaves links out and says which.

⇧↑/⇧↓, ⇧-click, ⌘-click and ⌘A select several items. Drag them out to other apps, including
their Open and Save windows; files dropped on a Pane, or on a folder in it, are copied there.

**Search.** ⌘F looks in the names of everything below the focused Pane's folder, ⇧⌘F inside the
files; pressing the other one switches and keeps the text. Results appear as they are found. Return
or ↓ goes into them, and every key works there as it does on files: Return renames, ⇧Return opens,
⌫ moves to the Trash. ⌘R shows a result in its folder. Escape brings the folder back as it was.

Letter case never matters, and the text is looked for exactly as typed, within one name or one
line. Files that Git ignores are searched too. Hidden files are searched while ⇧⌘. shows them;
otherwise the search bar says they were left out, along with anything that couldn't be read or that
iCloud hasn't downloaded.

**Settings.** ⌘, opens the Settings page in place of the window's files, and Escape, ⌘, or Done
goes back to them as they were. Everything on it applies at once, in every window: the Default File
Viewer, hidden files, the Preview Panel, the question before deleting immediately, the Blood
Tools, restoring windows, the Dialog Helper and keyboard shortcuts. Tab or ↑/↓ move between settings; Space or Return changes one.

**Blood Tools.** Search runs inside the app. *Use the Blood Tools* in Settings, off by default, uses
`bfd` and `bgrep` instead: closed source, for Apple silicon only. The
app downloads them from the `anomalyco/tap` formulas into
`~/Library/Application Support/Rune Explorer/bin`, checks their sha256 and tries them on a small
folder before using them. They update only when you press *Update* in Settings; with the toggle on the
app looks once a day whether there is something newer, and with it off it never connects for them.
When they can't run, the built-in search takes over and the search bar says so.

**Windows.** ⌘N opens another window where the app starts. Each has its own Tabs, Panes and Preview
Panel; operations, undo and settings are shared. Closing a window leaves its operations running.
Folders opened from other apps go to the window in front. Quitting remembers the windows, Tabs,
Splits and folders, and opening the app without a path brings them back; *Restore tabs and windows*
in Settings turns that off and forgets them. A folder that is gone, or doesn't answer within 400 ms,
opens where the app starts instead. Window positions, histories and selections aren't kept.

**Keyboard shortcuts.** In Settings, press a command's shortcut and type the new keys. They need ⌘ or
a function key, and keys that another command or macOS has are refused by name. ⌫ brings back one
default, *Reset All* every one. The Edit menu's own commands and ⌘1…⌘9 stay fixed.

**Dialog Helper.** Off by default. Once on in Settings, ⌥⌘O takes the Open or Save window another app
has up to the focused Pane's folder, through that window's own Go to Folder. It never opens or saves;
that stays with you. It needs the Accessibility permission, which only you can grant, and does nothing
without it. It works with the standard macOS windows, one at a time: with several up it asks you to
close some first. Checked on macOS 27.2 only.

**Path bar.** Click the path at the top (or press ⇧⌘G) to type a location: `~` and `..` work,
Tab completes a folder name, Return goes there, Escape cancels. Clicking a folder in the path goes
straight to it.

**Columns.** Click a column header to sort by it, again to reverse; ⌃⌥⌘1/2/5/6 sort by name,
kind, date modified and size. Drag a header's edge to resize. Names sort folders first, then
naturally (`file9` before `file10`). Sort, column widths and hidden files are remembered in
`~/Library/Application Support/br.com.p4cs.RuneExplorer/prefs.json`.

**Default File Viewer.** *Default File Viewer* in Settings sets
`NSFileViewer`, so "Show in Finder" and "Reveal in Finder" in other apps open the item's folder
here with the item selected; picking Finder there gives the role back. Apps pick
up the change when they restart. It needs the bundled app (`scripts/bundle.sh --install`), which
declares the bundle id `br.com.p4cs.RuneExplorer`. Folder double-clicks in Finder are not taken
over (see `docs/adr/0002-*`).

**Finder Extension.** The bundled app embeds a Finder Sync extension (built and signed by
`scripts/bundle.sh`) that adds *Open in Rune Explorer* for a single folder and *Reveal in Rune
Explorer* for a file to Finder's right-click menu. `--install` turns it on; its button in Settings
opens the place where it is turned off and on again: System Settings →
General → Login Items & Extensions → Extensions → By App → Rune Explorer (its category reads File
Providers). Check it with
`pluginkit -m -v -i br.com.p4cs.RuneExplorer.FinderExtension` (a leading `+` means enabled). It
covers only the startup volume (`/`); external volumes under `/Volumes` are not covered.

**Signing.** `scripts/bundle.sh` signs with one persistent self-signed certificate, *Rune
Explorer Local Signing*, so the code identity (and with it Accessibility and other privacy grants)
survives rebuilds. `scripts/signing-identity.sh` creates it once in a dedicated keychain,
`~/Library/Keychains/rune-explorer-signing.keychain-db`, never the login keychain.

File icons are Pierre's file-tree set (see THIRD_PARTY_NOTICES.md).

## Tests and benchmarks

```sh
cargo test --release                                       # unit + headless UI tests
scripts/make-fixture.sh /tmp/rune-explorer-fixture-100k    # 100k-entry folder
cargo test --release -- --ignored --nocapture              # headless 100k frame times, push microbench
CARGO_TARGET_DIR=target/bench cargo build --release --features bench   # Rune tooling + frame logs
target/bench/release/rune-explorer --snap shot.png         # headless render
scripts/bench-startup.sh 15                                # cold start → first presented frame (real window)
RUNE_EXPLORER_BIN=target/bench/release/rune-explorer scripts/bench-frames.sh   # real-window frame times
```

`scripts/bench-sortkey.sh` and `scripts/bench-headless.sh` are headless. The real-window scripts
launch the app normally; see `bench/README.md` for the inactive/placed mode and the result
format. Raw results go to `bench/results/`.

## License

MIT, see [LICENSE](LICENSE). The file icons (Apache 2.0) and the site's OpenMono font (OFL) keep their own licenses: see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [OFL.txt](site/public/explorer/OFL.txt).
