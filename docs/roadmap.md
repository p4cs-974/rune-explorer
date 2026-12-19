# Roadmap

Rune Explorer is a daily driver for its author first and a public showcase second. Speed is the pitch, so every milestone keeps it fast. Terms are defined in [CONTEXT.md](../CONTEXT.md).

## Product

- macOS first. Code that touches the filesystem stays behind one boundary so other platforms remain cheap to add later.
- Open source, MIT licensed. Each version is also a download on the project site (Apple silicon), built by `scripts/release.sh`. It isn't notarized until there's a paid Apple Developer account, so people allow it once in System Settings. Builds are signed with one persistent self-signed certificate so their signing identity stays the same across rebuilds.
- The showcase has three parts: a reproducible benchmark harness against Finder on the same machine (cold start, a 100k-entry folder, search), a 30–60 second demo driven only from the keyboard, and an engineering write-up.
- Whenever a measurement shows a real gain, the project site ([p4cs.com.br/explorer](https://p4cs.com.br/explorer)) gets the new numbers with charts, built from the raw results in `bench/results/`. The first benchmarks page goes up as a PR the owner merges; later updates that only add data merge themselves once the Cloudflare build passes.

## Milestones

### v0.0.0: Simple file manager

Browse folders from the home directory, back and forward, parent folder, a path bar, arrow keys and type-to-select, open files in their default app, a hidden-files toggle. Measured targets: first listing in under 150 ms, a 100k-entry folder that never freezes the UI, scrolling at the display's refresh rate.

### v0.1: Core loop

- Speed work against the benchmark harness.
- Mac-native shortcuts (Finder-compatible) plus a Cmd+K command palette. No Vim mode.
- Paths and hidden files are visible.
- List view only, with sortable, resizable columns whose settings apply globally, not per folder.
- Rune Explorer becomes the Default File Viewer: "Show in Finder" and "Reveal" in other apps open it ([ADR 0002](adr/0002-reveal-requests-and-finder-extension-not-folder-handler.md)).

### v0.2: Layout and previews

- Tabs. Each Tab can Split into two Panes, each with its own history. Turning Split off keeps the Focused Pane.
- One Preview Panel per window, following the Focused Pane. Rune's built-in viewers handle images, PDF, text and code, Markdown, audio and video; an embedded QuickLook view covers every other type.
- Finder Extension: Rune Explorer's actions in Finder's main right-click menu.

### v0.3: File operations

- A queue for operations, conflict handling, cut and paste, undo.
- Drag files out to other apps, their Open and Save windows included, and copy a file's path. Files dropped on Rune Explorer are always copied.
- Return renames, as in Finder; ⇧Return opens, as do ⌘↓ and ⌘O.
- Two ways to delete: ⌫ moves items to the Trash; ⌘⌫ deletes them outright, after a confirmation. This is a deliberate break from Finder, where ⌘⌫ moves to the Trash. The confirmation has a "Don't ask again" option, and a setting turns it back on.
- Undo (⌘Z) and redo (⇧⌘Z) cover every file operation since the app opened, across all its windows, with no step limit, and are cleared on quit:
  - Rename, move and new folder are reversed; a copy is moved to the Trash.
  - Move to Trash, and Replace in a name clash, put the item back where it was.
  - ⌘⌫ can't be undone.
  - If something else has changed or moved an item since, undo skips that item and says so.
- Name clashes:
  - Copying or duplicating within the same folder never asks: the copy is named like Finder's (`name copy.ext`, then `name copy 2.ext`).
  - Copying or moving into a folder that already has that name pauses only that operation in the queue and asks once: **Keep Both** (the default; the incoming item becomes `name 2.ext`), **Replace** or **Skip**. Folders also offer **Merge**. "Apply to all" covers the rest of that operation.
  - Replace moves the old item to the Trash, so undo can bring it back.
  - Renaming to a name that's taken is refused in place; the name field stays open.

### v0.4: Search

- Search runs inside the app on ripgrep's Rust crates.
  - ⌘F finds names and ⇧⌘F contents, below the Focused Pane's Location. Results stream in, and a new keystroke cancels the old search.
  - Results behave as files: Return renames, ⇧Return opens, ⌫ moves to the Trash. ⌘R shows one in its folder. Escape returns to the folder as it was.
  - Git-ignored files are always searched. Hidden files follow Show Hidden Files, and the Search Bar says when they are left out, along with anything that couldn't be read or isn't downloaded from iCloud.
- An opt-in Blood toggle uses the Blood Tools instead. The app installs and updates them itself ([ADR 0001](adr/0001-search-built-in-with-optional-blood-tools.md)).
- A Settings page (⌘,) in place of the window's Tabs and Panes, with every setting as it is now: Default File Viewer, Finder Extension, hidden files, Preview Panel, the question before deleting immediately, Blood Tools. Escape goes back to the window as it was.
- New Window (⌘N), opening where the app starts. The Operation Queue and the Undo History stay one per app; Tabs, Panes, focus and the Preview Panel are per window. ⌘W closes the current Tab first, and the window only when one Tab is left. Links and reveal requests go to the frontmost window.

### v0.5: Around the files

- Dialog Helper, opt-in: ⌥⌘O takes another app's Open or Save window to the Focused Pane's Location through that window's Go to Folder. It never confirms one. Needs the Accessibility permission, or "System & App Protection Override" from macOS 27.3 on.
- Quick Look: Space shows the selected item over the list, ↑/↓ browse.
- Return on several items renames them all, with find and replace, a pattern and every new name shown first. Nothing is renamed while one clashes, and it undoes as one Operation.
- Compress and Extract ZIP files as Operations. Archives that could write outside their folder are refused whole.
- Windows, Tabs, Splits and Locations come back on launch.
- Shortcuts can be changed in Settings, with conflicts refused and a reset.

### After v0.5

- Other archive formats, and passwords.
- Window positions on launch.

## Parked decisions

- **Decision Model features: dropped for now** (owner's call, 2026-12-18). No milestone. If they come back: the user brings their own endpoint and key, local endpoints and popular APIs both work, and only file names, paths and metadata leave the Mac unless the user turns on contents for a feature. Open questions then:
  - **What the Decision Model decides.** Candidates: where a new download should go, what kind of file something is, which duplicate to keep, and whether to act or ask first.
  - **Which endpoint types to support.** Gemini Decisions (what the author will test with) and Jev share most question shapes. An OpenAI-compatible route with logprobs would cover local models. Claude can't serve as a Decision Model because it returns no logprobs. Gemini's free tier lets Google use inputs to improve its products, with possible human review, so it must never be the default for users. Its terms also allow only the paid tier for users in the EU, Switzerland and the UK.
- **Manual check:** confirm that an Accessibility permission survives a rebuild of a build signed with the self-signed certificate.
