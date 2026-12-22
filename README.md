# MyTed

A compact Linux text editor for notes, everyday editing and large files. MyTed uses Rust for the text engine and Qt 6 Widgets for the desktop interface. The project is in alpha.

## Install

You need Rust with Cargo (edition 2024), a C++17 compiler, Qt 6 development tools including `qmake6` and `rcc`, PCRE2, pkg-config and Python 3. Use Qt 6.9 or later for emoji font fallback.

```sh
git clone https://github.com/ItsMeSamey/myted.git
cd myted
./install.sh
~/.local/bin/myted README.md
```

The installer registers the desktop entry and icon under the user data directory. Add `~/.local/bin` to your PATH to run `myted` from a terminal.

### Syntax highlighting

Install optional syntax definitions and parsers separately. The installer uses curl, verifies pinned SHA-256 checksums and builds native parsers with the system C compiler.

```sh
myted-grammars syntect rust python json
# Or install every supported language
myted-grammars all
```

Restart MyTed to load the new grammars. Run `myted-grammars --help` for language IDs.

## Editing

| Keys | Action |
| --- | --- |
| Alt | Toggle the menu bar |
| F2 | Name a scratch buffer |
| Ctrl+Shift+O | Recover a closed buffer |
| Ctrl+Shift+H | Browse branching history. Double-click a revision to restore it |
| Ctrl+click / Ctrl+Alt+↑ or ↓ | Add a cursor |
| Ctrl+D / Alt+F3 | Select the next occurrence or all occurrences |
| Ctrl+Shift+L | Split a selection into cursors by line |
| Ctrl+L / Ctrl+Shift+D | Select a line or duplicate a line or selection |
| Ctrl+C / Ctrl+X | Copy or cut selections, or whole lines when nothing is selected |
| Ctrl+F / Ctrl+H | Find or replace, including PCRE2 patterns |
| Alt+Enter | Select all matches from the find panel |
| Ctrl+Space | Suggest words from the buffer |

Scratch buffers persist automatically. For an edited file, **Keep Changes** archives the draft and leaves the file on disk untouched. Recovery data includes document contents and history. It lives in `$XDG_STATE_HOME/myted` (default `~/.local/state/myted`). Back up the entire directory with the editor closed.

Files over 32 MiB open in bounded pages. Use Ctrl+PgUp and Ctrl+PgDown to navigate, Ctrl+Shift+G to jump to a byte offset and Ctrl+Shift+E to edit a valid UTF-8 page. Save before leaving an edited page.

## Development

```sh
cargo build --locked
cargo fmt --check
sh tests/check.sh
sh tests/grammars.sh
```

The integration suite runs Qt offscreen with isolated session state. The grammar test needs network access. Rust modules live in `src/`. The Qt widget implementation and desktop integration are in `src/ui.cpp` and `packaging/`.

## License

[MIT](LICENSE) © 2026 ItsMeSamey. Third-party grammars retain their own licenses.
