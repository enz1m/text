# Changelog

## 0.1.38 — 2027-01-01

- Choose line endings from the status bar without opening a dialog.

## 0.1.37 — 2027-01-01

- If you change the document format while saving, Text remembers that you still have unsaved changes.

## 0.1.36 — 2026-12-31

- The Assistant says that it only opens a document when nothing in it changes.

## 0.1.35 — 2026-12-31

- The Assistant shows which document it wants to change.

## 0.1.34 — 2026-12-30

- The first window uses your chosen light or dark colors immediately. The app also redraws more reliably with software rendering.

## 0.1.33 — 2026-12-28

- Print errors disappear after a few seconds.

## 0.1.32 — 2026-12-26

- In full screen, the app reaches every edge of the screen.

## 0.1.31 — 2026-12-26

- Save documents on USB sticks and network drives.
- A recovered document keeps its text encoding.
- When a file changed on the disk, the notice stays until you decide what to do, also after a recovery.

## 0.1.30 — 2026-12-23

- The text of a file that is deleted while open is kept.
- Workspace folders stay up to date with the disk.
- Replace all works when only another open tab has matches.
- New documents can be saved in every folder you choose.
- Files with form feeds open with the right characters.
- Clear messages when a file can't be saved.
- Search on the desktop also finds your documents.
- Settings has a sidebar with its pages.
- Everything in the app grows with the text size you choose in Settings.
- Menus are calmer and wide enough for their text, and tooltips appear only where an icon needs explaining.
- The new texts are available in all supported languages.

## Unreleased

- The desktop’s Search shows the documents you have open in Text.
- Settings has its pages in a sidebar, with the editor colors in a group of their own.
- UTF-8 files with form feeds, such as RFCs, or with terminal colours open as UTF-8 text. Some opened as Windows-1252 with broken letters, and saving new letters damaged the file.
- A write-protected file is no longer replaced when you save.
- The message about a failed save goes away when you save again.
- When an open file is deleted or moved, Text says so, offers to save it again, and asks before closing the tab.
- Workspace folders show files that were added, renamed or removed when you come back to Text, open the folder or save a new file.
- Lines below the last change stay visible after “Replace all”, after undoing it and after indenting a selection made upwards.
- Without graphics acceleration, a tab no longer shows the text of another tab after “Replace all” in all open tabs.
- “Replace all” in all open tabs also works when only another tab has matches.
- Saving a file that has several names (hard links) explains why it was refused.

## 0.1.29 — 2026-12-22

- Closing a tab with unsaved changes now offers Save, and pressing Enter in that dialog no longer throws your changes away.
- The line and column shown after recovering a document are correct.
- German labels fit their buttons.

## 0.1.28 — 2026-12-20

- Add Assistant support for appending text to open documents.

## 0.1.27 — 2026-12-20

- Let Assistant work with the document you approve in an open editor.

## 0.1.26 — 2026-12-20

- Open About in Settings to see the app version, licence, website and source code.

## 0.1.25 — 2026-12-20

- This update includes enzUI support for clearing search fields and more even borders around full-width content.

## 0.1.24 — 2026-12-16

- Screen readers can now see and read the app.

## 0.1.23 — 2026-12-16

- The app command is now enzim-text, and integration with the desktop uses the dev.enzim service names.

## 0.1.22 — 2026-12-15

- The app ID is now dev.enzim.Text.

## 0.1.12 — 2026-12-02

- Read Aloud uses the app's selected language.

## 0.1.11 — 2026-12-02

- Large files open faster.

## Unreleased

- Read the selection or document aloud with a local voice and stop playback from the status bar.

## 0.1.6 — 2026-11-30

- Translate the app into the supported desktop languages.

## 0.1.5 — 2026-11-30

- Count a final newline as a line ending in document statistics.

## 0.1.2

- Open a file from your file manager while Text is closed and start typing as soon as the editor appears.

## 0.1.0

- Edit plain text and source files in a native tabbed editor.
- Public enzUI Alpha 0.1 with native themes and system/theme fonts.
