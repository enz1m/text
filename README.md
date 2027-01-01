# Text

Edit plain text and source files in a native tabbed editor. Built with [enzUI](https://github.com/enz1m/enzui).

[Text on enzim.dev](https://enzim.dev/apps/text)

<table>
  <tr>
    <td align="center"><a href="docs/screenshots/window-light.png"><img src="docs/screenshots/window-light.png" width="390" alt="Text showing a Markdown document, light"></a><br><sub>Light</sub></td>
    <td align="center"><a href="docs/screenshots/window-dark.png"><img src="docs/screenshots/window-dark.png" width="390" alt="Text showing a Markdown document, dark"></a><br><sub>Dark</sub></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><a href="docs/screenshots/code.png"><img src="docs/screenshots/code.png" width="390" alt="Text: a Python file with syntax colours"></a><br><sub>A Python file with syntax colours</sub></td>
  </tr>
  <tr>
    <td align="center"><a href="docs/screenshots/desktop-moss.webp"><img src="docs/screenshots/desktop-moss.webp" width="390" alt="Text beside Terminal, moss colours"></a><br><sub>Text beside Terminal, moss colours</sub></td>
    <td align="center"><a href="docs/screenshots/desktop-ink.webp"><img src="docs/screenshots/desktop-ink.webp" width="390" alt="Text beside Terminal, ink colours"></a><br><sub>Text beside Terminal, ink colours</sub></td>
  </tr>
</table>

Click a screenshot to enlarge. The screenshots show example data.

## Features

- Tabs, workspace folders and syntax highlighting.
- Find/replace, go to line, printing and file activation.
- Atomic saves, restored sessions and unsaved-document recovery.

## Install with Flatpak

Run these commands on an x86-64 Linux desktop with Flatpak.

```sh
flatpak remote-add --user --if-not-exists enzim https://flatpak.enzim.dev/enzim.flatpakrepo
flatpak install --user enzim dev.enzim.Text
```

If the launcher opens an older build, see [Flatpak troubleshooting](https://enzim.dev/docs/apps#install-with-flatpak).

## Build and run

Use Rust **1.99.1** (minimum **1.95**), a C/C++ toolchain and pkg-config.
Linux UI builds need Wayland/XKB, GLib/GIO, fontconfig and Vulkan/EGL development support.

```sh
git clone https://github.com/enz1m/text.git
cd text
cargo build --locked
cargo run --locked
```

Dependencies pin public [enzUI source](https://github.com/enz1m/enzui)
and its matching public foundation forks. No sibling framework checkout is needed.
Wayland is enabled by default; use `--features x11` when X11 support is needed.
Use `cargo build --release --locked` for an optimized binary.

## Files and desktop integration

Open plain text, Markdown, source files, JSON, TOML, YAML, XML and other text formats. Command-line paths and file URIs target the existing window. Files are edited in place only after an explicit save.

## Requirements and limits

Text preserves unsaved drafts and reports failed writes. Very large documents use bounded editing/restore paths. Printing and native file dialogs depend on host portal/printer support.

Shared enzUI theme settings apply live. Translations are under `assets/locales`;
locale coverage varies.

## Development

```sh
cargo fmt --all -- --check
ICED_TEST_BACKEND=software cargo test --locked --all-targets -- --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
```

Keep tests for durable workflows, data integrity, resource ownership and security
boundaries. See [contributing](CONTRIBUTING.md).

Licensed under [MIT](LICENSE); retained dependency notices and licenses apply to
third-party code and assets.

## Community

Questions, ideas or something to show? Join the [enzimOS forum](https://forum.enzim.dev).
