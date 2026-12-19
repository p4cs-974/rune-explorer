# Rune Explorer

A keyboard-first, fast macOS file manager that the user reaches for instead of Finder. Built for daily use first and as a public showcase second.

## Language

### Browsing

**Pane**:
One folder listing with its own Location and its own back/forward history.
_Avoid_: view, browser, column

**Location**:
The folder path a Pane shows, spelled the way the user got there, through any symlinks (`/tmp`, not `/private/tmp`).
_Avoid_: real path, canonical path, cwd

**Window**:
Its own Tabs, Focused Pane and Preview Panel. Settings, the Operation Queue and the Undo History are the app's, the same in every Window.
_Avoid_: workspace, instance

**Settings Page**:
The page that takes the place of a Window's Tabs and Panes to show and change the app's settings. Closing it brings them back as they were.
_Avoid_: preferences, settings window, options

**Tab**:
A unit of the Window that holds one Pane, or two side by side when Split is on.
_Avoid_: window, workspace

**Split**:
A per-Tab toggle that shows a second Pane beside the first. Turning it off keeps the Focused Pane.
_Avoid_: dual-pane mode, commander mode

**Focused Pane**:
The one Pane in the window that receives keyboard input and drives the Preview Panel.
_Avoid_: active pane, current view

**Preview Panel**:
A fixed, collapsible side panel, one per window, that shows the Focused Pane's selected item's contents or metadata.
_Avoid_: preview popup, inspector

**Quick Look**:
The selected item shown over the list for as long as it takes to look, opened and closed with Space. The Preview Panel stays as it was.
_Avoid_: preview, full-screen preview

### File operations

**Operation**:
One thing the user asked to happen to files: a copy, move, rename, new folder, duplicate, move to the Trash or delete, of however many items. It finishes, fails or is cancelled as one.
_Avoid_: task, transfer, action (an Action is any command in the palette)

**Operation Queue**:
Every Operation running now, each on its own, so one that waits for an answer holds up only itself. One per app, shared by all its windows.
_Avoid_: transfer manager, job list

**Operations Strip**:
The lines along the bottom of the window, one per Operation that has run a while or waits for an answer, each with its progress and a way to stop it.
_Avoid_: progress window, activity panel

**Batch Rename**:
One Operation that gives several items new names from a find and replace and a pattern, all shown before any changes. It renames nothing while one of the names can't be used.
_Avoid_: bulk rename, multi-rename

**Compress**, **Extract**:
The Operations that make a ZIP of items and that unpack one, each beside the original. An archive that isn't safe is refused whole, never in part.
_Avoid_: zip, unzip, archive (as a verb)

**Name Clash**:
An Operation bringing an item into a folder that already holds that name. The answers are Keep Both, Replace, Skip and, for two folders, Merge.
_Avoid_: conflict, collision, duplicate

**Delete Outright**:
Removing items without the Trash, for good. Never shortened to "delete" where Move to Trash could be meant.
_Avoid_: permanent delete, hard delete

**Undo History**:
Every Operation since the app opened, in order, with what each changed on disk. One per app, shared by all its windows, gone when it quits.
_Avoid_: undo stack, journal

### Search

**Search**:
Looking for text in the Names or in the Contents of everything below a Location, in one Pane. It never skips anything the user can see there without saying so.
_Avoid_: filter (it would cover only the folder shown), find, query

**Result**:
An item a Search found. It takes a row in the Pane and every key and Operation works on it as on the file it is.
_Avoid_: match, hit

**Search Bar**:
The field at the top of a Pane while a Search is open, with what was found and what was left out. Closing it brings the folder back as it was.
_Avoid_: search panel, search overlay

**Built-in Search**:
Search done by the app itself, with ripgrep's Rust crates. Always there, and what takes over when the Blood Tools can't run.
_Avoid_: ripgrep search, default backend

**Blood Tools**:
Blood's `bfd` and `bgrep` binaries, installed and updated by the app, used for search only when the user turns them on.
_Avoid_: bgrep (alone: Homebrew has an unrelated tool by that name), Blood search engine

### System integration

**Default File Viewer**:
The role macOS gives to the app that opens when another app asks to reveal a file ("Show in Finder", "Reveal in…").
_Avoid_: default Finder, Finder replacement

**Finder Extension**:
The small companion that Finder loads to put Rune Explorer's actions directly in Finder's main right-click menu.
_Avoid_: Services item, Quick Action, plugin

**Dialog Helper**:
The opt-in command that takes another app's Open or Save window to the Focused Pane's Location. It never replaces or confirms those windows.
_Avoid_: dialog replacement, open panel override

### Intelligence

**Decision Model**:
(Shelved: no features use one for now.) A model that, given a question and a fixed set of options, returns a score or probability for each option in one pass, with no generated text. Jev (TypeSafe AI) is the reference example.
_Avoid_: LLM, AI assistant, chatbot, agent
