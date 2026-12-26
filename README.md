# MyTed

Arch/AUR package: `itsmesamey.myted`. The executable remains `myted`.

A compact Linux text editor for notes, everyday editing and large files. MyTed uses Rust for the text engine and Qt 6 Widgets for the desktop interface. The project is in alpha.

## Install

Python 3.9+ verifies the SmallThingz/ui archive against `ui.lock` before
C++ compilation. makepkg fetches it automatically. install.sh uses curl and
sha256sum if the archive is missing. For direct Cargo builds and tests,
run the following once from the repository root or set
`SMALLTHINGZ_UI_ARCHIVE` to an existing absolute archive path.

```sh
pin=$(python3 scripts/stage_ui.py --pin) || exit 1
_ui_commit=${pin% *}
_ui_sha256=${pin#* }
curl -fLsS "https://codeload.github.com/SmallThingz/ui/tar.gz/$_ui_commit" -o "smallthingz-ui-$_ui_commit.tar.gz"
```

Keep the archive available for offline builds. The verified cache under
`build/smallthingz` contains only MyTed and its required headers and licenses,
keyed by content. Update the commit and archive SHA-256 in both ui.lock and
PKGBUILD and regenerate .SRCINFO when changing the pin.


On Arch Linux, build and install from this checkout with `makepkg -si`. The package declares runtime, build and optional grammar dependencies separately.

You need Rust with Cargo (edition 2024), a C++17 compiler, Qt 6 development tools including `qmake6` and `rcc`, PCRE2 and pkg-config. Use Qt 6.9 or later for emoji font fallback.

```sh
git clone https://github.com/ItsMeSamey/myted.git
cd myted
./install.sh
~/.local/bin/myted README.md
```

The installer registers the desktop entry and icon under the user data directory. Add `~/.local/bin` to your PATH to run `myted` from a terminal.

### Syntax highlighting

Install optional syntax definitions and parsers separately. The Rust grammar installer uses curl and tar, verifies pinned SHA-256 checksums and builds native parsers with the system C compiler.

```sh
myted grammars syntect rust python json
# Or install every supported language
myted grammars all
```

Restart MyTed to load the new grammars. Run `myted grammars --help` for language IDs.

## Editing

| Keys | Action |
| --- | --- |
| Alt | Toggle the menu bar |
| F2 | Name a scratch buffer |
| Ctrl+I | Document info, including position, word count, syntax and encoding |
| Ctrl+Shift+O | Recover a closed buffer |
| Ctrl+Shift+H | Browse branching history. Double-click a revision to restore it |
| Ctrl+click / Ctrl+Alt+↑ or ↓ | Add a cursor |
| Ctrl+D / Alt+F3 | Select the next occurrence or all occurrences |
| Ctrl+Shift+L | Split a selection into cursors by line |
| Ctrl+L / Ctrl+Shift+D | Select a line or duplicate a line or selection |
| Ctrl+Shift+↑ or ↓ | Move selected lines together |
| Ctrl+Shift+K | Delete selected lines |
| Ctrl+] / Ctrl+[ | Indent or unindent the selected lines |
| Ctrl+C / Ctrl+X | Copy or cut selections, or whole lines when nothing is selected |
| Ctrl+F / Ctrl+H | Find or replace, including PCRE2 patterns |
| Alt+Enter | Select all matches from the find panel |
| Ctrl+Space | Suggest words from the buffer |

Closing a modified tab, including an untitled or named scratch buffer, prompts you to **Save**, **Keep**, **Discard** or **Cancel**. Keep archives the draft without writing to the original file. Quitting MyTed preserves open buffers automatically. Recovery data includes document contents and history. It lives in `$XDG_STATE_HOME/myted` (default `~/.local/state/myted`). Back up the entire directory with the editor closed.

Files over 32 MiB open in 256 KiB windows. MyTed maps only the requested region, falls back to positional reads when mapping is unavailable and streams whole-file searches in bounded chunks. Use Ctrl+PgUp and Ctrl+PgDown to navigate, Ctrl+Shift+G to jump to a byte offset and Ctrl+Shift+E to edit a valid UTF-8 page. Save before leaving an edited page.

## Development

```sh
cargo build --locked
cargo fmt --check
sh tests/check.sh
sh tests/grammars.sh
```

The integration suite runs Qt offscreen with isolated session state. The grammar test needs network access. Rust owns the workspace, sessions, file I/O, text buffers, history, editing plans, search, highlighting and single-instance transport. In SmallThingz/ui under `native/applications/myted`, the desktop window lives in `src/ui.cpp`. The editor and highlighter widgets are in `src/editor.hpp` and `src/highlight.hpp`. Their Rust interface is declared in `src/qt_bridge.hpp`. The offscreen widget checks in `tests/qt_checks.hpp` run against the same binary you install.

## License

[MIT](LICENSE) © 2026 ItsMeSamey. Third-party grammars retain their own licenses.
