# MyTed

Arch/AUR package: `itsmesamey.myted`. The executable remains `myted`.

A compact Linux text editor for notes, everyday editing and large files. MyTed uses Rust for the text engine and Qt 6 Widgets for the desktop interface. The project is in alpha.

## Install

Python 3.9+ verifies the pinned SmallThingz/ui archive, separately pinned
shared staging helper, and exact source manifest before C++ compilation.
makepkg fetches both artifacts automatically. install.sh downloads missing
artifacts with curl and verifies both SHA-256 checksums. For direct Cargo
builds, fetch the same artifacts once from the repository root:

```sh
pin=$(python3 -I -B scripts/stage_ui.py --pin) || exit 1
_ui_commit=${pin% *}
_ui_sha256=${pin#* }
stage_pin=$(python3 -I -B scripts/stage_ui.py --stage-pin) || exit 1
_ui_helper_sha256=${stage_pin% *}
archive="smallthingz-ui-$_ui_commit.tar.gz"
helper="smallthingz-stage-$_ui_helper_sha256.py"
curl -fLsS "https://codeload.github.com/SmallThingz/ui/tar.gz/$_ui_commit" -o "$archive"
curl -fLsS "https://raw.githubusercontent.com/SmallThingz/ui/$_ui_commit/scripts/stage_ui.py" -o "$helper"
printf '%s  %s\n' "$_ui_sha256" "$archive" "$_ui_helper_sha256" "$helper" | sha256sum -c -
```

Keep both artifacts for offline builds, or set SMALLTHINGZ_UI_ARCHIVE and
SMALLTHINGZ_UI_HELPER to existing absolute paths. The private verified
cache under build/smallthingz contains only the exact selected MyTed
sources, headers and notices, with its existing content-derived key.
Entries must be mode 0644; the stager rejects drift without rewriting it.
If a legacy cache was created under a restrictive umask, use a new clean
cache with SMALLTHINGZ_UI_CACHE=build/smallthingz-verified rather than
altering the existing one. Update ui.lock, ui.stage.lock, ui.sources.sha256
and the matching PKGBUILD metadata together when changing a pin; regenerate
.SRCINFO. The shared bootstrap is Apache-2.0, with its license in scripts.

On Arch Linux, build and install from this checkout with `makepkg -si`. The package declares runtime, build and optional grammar dependencies separately.

You need Rust with Cargo (edition 2024), a C++17 compiler, Qt 6 development tools including `qmake6` and `rcc`, PCRE2, zlib and pkg-config. Use Qt 6.9 or later for emoji font fallback. Install the Qt SVG plugin (`qt6-svg` on Arch) for the window icon and its embedded fallback.

```sh
git clone https://github.com/ItsMeSamey/myted.git
cd myted
./install.sh
~/.local/bin/myted README.md
```

The installer registers the desktop entry and icon under the user data directory. Add `~/.local/bin` to your PATH to run `myted` from a terminal.

For the standalone development script `tests/check.sh`, provide the
independently pinned shared runtime helper and bubblewrap (`bwrap`).
The helper applies only to the scroll-end runtime fixture, not Cargo or
the other tests. The package source list already includes it, or fetch
the immutable helper once and verify it:

```sh
test_pin=$(python3 -I -B scripts/run_native_test_env.py --pin) || exit 1
test_commit=${test_pin% *}
test_sha=${test_pin#* }
test_helper="smallthingz-native-test-env-$test_sha.py"
curl -fLsS "https://raw.githubusercontent.com/SmallThingz/ui/$test_commit/scripts/native_test_env.py" -o "$test_helper"
printf '%s  %s\n' "$test_sha" "$test_helper" | sha256sum -c -
```

For offline tests, retain that file or set SMALLTHINGZ_UI_TEST_HELPER to
its existing path. The scroll-end runner uses a private no-bus offscreen
namespace and a bounded timeout; the shared helper supplies the runtime
environment inside it.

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

Files over 32 MiB open in 256 KiB windows. MyTed reads each window directly from its file offset and streams whole-file searches in bounded chunks. Use Ctrl+PgUp and Ctrl+PgDown to navigate, Ctrl+Shift+G to jump to a byte offset and Ctrl+Shift+E to edit a valid UTF-8 page. After a search or byte jump near the start of a file, the previous page can be shorter so Ctrl+PgDown returns to the same byte offset. Save before leaving an edited page.

## Presentation ownership

The pinned [SmallThingz UI](https://github.com/SmallThingz/ui) archive supplies the following files through `ui.sources.sha256`. Change shared widgets upstream and update the verified pins together.

| Surface | Owner |
| --- | --- |
| Native palette, theme, icons, tooltips, menus, scrollbars and tab styling | Shared Qt headers in `qt/include/smallthingz` |
| Editor window, dialogs, text interactions, highlighting, file drops and history drawing | App-specific Qt files in `native/applications/myted/src` |
| Window icon, embedded fallback and installed launcher image | One verified SVG in `native/applications/myted/resources`. The installed `myted-editor.svg` is an alias. |
| Search and editing semantics, syntax span colors and ranges, preferences and session persistence | Rust modules in this repository under `src` |
| Launcher name, command, MIME associations and window class | `packaging/myted.desktop` in this repository |

The shared UI is compiled into the application. The installed Qt SVG plugin renders the icon. Keep `MyTed` as the visible name and `myted` as the executable and desktop file stem.

## Development

Both builds require GNU `patch` (included in the Arch build dependencies).
They apply `src/mapped-search.patch` and `src/mapped-editor.patch` to
private build copies of the pinned MyTed window and editor. Mapped search,
page navigation and mapped saves use Qt’s worker pool. A nonmodal dialog
allows cancellation. Only the owning editor can apply a result. Page loads
recheck the request, document and file identity before replacing the view.

The command line, Open dialog and file drops queue files in order. After
path resolution MyTed checks the live tab and archive lists before reading
and again before admission. A worker builds an unattached Qt document
and seeds its undo history. Larger opens can preview the first lines while
preparation continues. Cancelling an open leaves the tab list unchanged.
Mapped navigation and search results use the same detached document path
except on giant rows, where the existing lazy layout avoids reshaping.

Save on an existing ordinary file snapshots the submitted undo revision
and performs encoding, conflict checks and durable replacement on a worker.
Save As resolves the chosen path in the background, reserves it in the
window and verifies the destination before committing. Save All works in
tab order without changing focus. Stopping a batch lets the current file
finish. A changed pending tab stops the batch and keeps its edits.

Startup opens an editable scratch buffer while the session loads. Recovery
refreshes files individually and preserves edits made before the original
tabs arrive. Recovery writes resume only after the merge. Closing the
window and choosing new save destinations wait for recovery to finish.
Run `MYTED_ASYNC_RECOVERY_SMOKE=1` with isolated temporary and state
directories to exercise delayed startup, concurrent typing, mapped undo,
Save As and batch cancellation.

Run `MYTED_ASYNC_FILES_SMOKE=1` in isolated temporary
and state directories to exercise delayed opening, first content paint,
concurrent typing, CRLF and Unicode round trips, cancellation and stale reads.

A mapped save captures one undo revision. Typing can continue, and undoing
back to the submitted revision restores its clean state after a successful
write. Cancel can stop a staged replacement before commit. After commit the
editor must consume its new backing identity. A directory sync warning keeps
the page dirty so a retry can confirm durability without rewriting the file.
Frame-changing line operations and closing the saving buffer wait for the
save to finish. Other buffers remain available.

Run `MYTED_DENSE_PAGE_SMOKE=1` in an isolated QA environment to exercise
typing, navigation, undo, cancellation and replacement races with a delayed
33 MiB save. The fixture reports process-wide write characters and peak
resident memory from Linux procfs. These counters include application
overhead and do not measure physical disk traffic.

Run the offscreen QA binary with `MYTED_LARGE_SMOKE=1` in an isolated
state and temporary directory on a sparse-capable filesystem. The 3 GiB
fixture reports dispatch, first progress paint and first positive progress
in microseconds (`-1` if unobserved), plus total search time in milliseconds.
It also measures a growing mapped edit and verifies the saved bytes.
Filesystems without extent queries use the buffered save path.

The QA build also applies `tests/qt-checks.patch` to a
build-directory copy of the pinned widget fixture. It exercises 2,048 paired
Return edits and their undo and redo through Qt. Set `MYTED_UNDO_SPLICE_PERF=1`
on the optimized `myted-qa` binary to measure undo after insertion, Delete
and replacement across a reversed multiline selection. The native style reserves
the outer column for the menu frame. The fixture checks the frame separately
from row fills and checkmark colors. The verified UI cache stays unchanged.

The real-grammar parity tests need an isolated grammar directory. To prepare
it once with network access, run these commands from the repository root.

```sh
export XDG_DATA_HOME="$PWD/.tmp/grammar-data"
cargo build --locked --bin myted
target/debug/myted grammars all
export MYTED_TEST_GRAMMARS=1
```

Keep those environment settings for the test run.

```sh
cargo build --locked
cargo fmt --check
sh tests/check.sh
sh tests/grammars.sh
```

The integration suite runs Qt offscreen with isolated session state. The grammar test needs network access. Rust owns the workspace, sessions, file I/O, text buffers, history, editing plans, search, highlighting and single-instance transport. In SmallThingz/ui under `native/applications/myted`, the desktop window lives in `src/ui.cpp`. The editor and highlighter widgets are in `src/editor.hpp` and `src/highlight.hpp`. Their Rust interface is declared in `src/qt_bridge.hpp`. The installed release has no synthetic widget fixture dispatch, fixture-only environment switches or history-graph measurement counters. The offscreen widget checks in `tests/qt_checks.hpp` run in a separate, never-installed QA executable using the same editor implementation and optimized dependencies:

```sh
cargo rustc --release --locked --no-default-features --features qa-fixtures --bin myted-qa -- -Cdebug-assertions=yes
```

The explicit fixture feature is rejected in a non-test binary without debug assertions. The package checks both distinct artifacts, then installs only ordinary `myted`. Native black-box product tests still use ordinary `myted`.

## License

[MIT](LICENSE) © 2026 ItsMeSamey. Third-party grammars retain their own licenses.

## Private local packages

For personal use only, keep the private package output separate from
distributable builds. Set an explicit durable notice store outside package
and temporary build directories:

```sh
MY_LOCAL_PACKAGE=1 MY_LOCAL_NOTICE_DIR=/absolute/durable/notice-store \
  PKGDEST=/absolute/private-package-output makepkg --force
```

The private profile omits the owner's original MIT license copy from the
installed package. With an explicit notice store, exact dependency notice
bytes are kept as content-addressed gzip objects and indexed JSON records
under that store, instead of being copied into each private package. With
no store configured, required dependency notices remain in the package.
Python is required for the external-record option. Do not redistribute
private-profile packages. Ordinary builds retain all license files and
notices; source licenses and original attribution are unchanged.
