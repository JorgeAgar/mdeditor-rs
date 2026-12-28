# Testing

mdeditor is changed by people and by AI agents. The tests exist so that a
change that breaks something, or changes behavior by accident, fails before it
is committed. This page explains what is tested where, how to run it, and how
to update expected outputs when a change is intended.

## The one command

```sh
scripts/check.sh            # fmt, guards, clippy -D warnings, all workspace tests (`ci` profile)
scripts/check.sh --dev      # same, using the `dev` profile instead of `ci`
scripts/check.sh --quick    # fmt, guards, clippy, core + docs tests (the pre-commit hook)
scripts/check.sh --release  # also build the release binary and check its size
scripts/check.sh --e2e      # also run the window tests (opens windows for a moment)
scripts/check.sh --bless    # accept intentional guard changes (see below)
scripts/install-hooks.sh    # install the pre-commit hook (runs check.sh --quick)
```

`scripts/check.sh` must pass before every commit. It stops at the first failing
step and says how to fix it. It defaults to the `ci` cargo profile (unoptimized
dependencies, no debug info, incremental locally) so local
runs and worktrees stay fast and reuse a single `target/ci` tree; when working
across multiple git worktrees, exporting a shared `CARGO_TARGET_DIR` avoids
cold-recompiling GPUI and its dependencies in each worktree. CI
(`.github/workflows/ci.yml`) runs the same script on every pull request with
`CARGO_INCREMENTAL=0`.

To exercise the editor with a real helper and an unsaved tab on Unix, run

```sh
cargo build --profile ci -p mdeditor-pdf
PATH="$PWD/target/ci:$PATH" cargo test --profile ci -p mdview export_unsaved_draft_with_standalone_helper -- --ignored
```

The `ci` profile uses optimization level 1 for `mdview` and `mdview-core`
to keep recursive rendering and parsing of deeply nested lists and quotes
within the normal thread stack. PDF CLI tests check structure tags and
image descriptions, and use Poppler when available to check Arabic text extraction.

## What is tested where

```mermaid
flowchart TD
    subgraph core["crates/mdview-core/tests (seconds, no GPUI)"]
        snap["snapshots.rs<br/>fixtures/*.md → readable dump"]
        hl["highlight.rs<br/>token snapshot per language"]
        tex["latex.rs<br/>tables of every command"]
        props["props.rs<br/>property tests (invariants)"]
        spec["spec.rs<br/>CommonMark + GFM examples"]
    end
    subgraph app["src/ unit tests (cargo test -p mdview)"]
        pure["tabs.rs, links.rs, cli.rs, rows.rs<br/>pure logic"]
        http["http.rs<br/>loopback image downloads + redirects"]
        theme["theme.rs<br/>contrast ratios"]
        gfx["graphics/tests.rs<br/>math goldens, Mermaid"]
        viewer["viewer/app_tests.rs<br/>Viewer on GPUI's test platform"]
    end
    subgraph e2e["tests/ (the real binary, files as text)"]
        cli["cli.rs<br/>--help, socket handoff, windows"]
        docs["docs_sync.rs<br/>keys, links, paths"]
    end
    subgraph exporter["crates/mdeditor-pdf"]
        layout["layout.rs<br/>markup, image boundaries, SVG"]
        pdfcli["tests/cli.rs<br/>file export and editor protocol"]
        pdfgfx["tests/graphics.rs<br/>embedded glyphs and SVG labels"]
    end
    subgraph guards["scripts/guards"]
        deps["runtime-deps.sh"]
        size["binary-size.sh"]
        patch["gpui-patch.sh"]
    end
```

| Layer | Where | What it catches |
| --- | --- | --- |
| Parser snapshots | `crates/mdview-core/tests/snapshots.rs`, `fixtures/*.md` | Any change in the block model: text, inline styles, links, slugs, tables, lists, callouts, math, front matter |
| Highlighter | `crates/mdview-core/tests/highlight.rs`, `code/*.txt` | Token changes for every language; a new language without a sample |
| Inline LaTeX | `crates/mdview-core/tests/latex.rs` | The Unicode output of every symbol, function, accent and structure |
| Properties | `crates/mdview-core/tests/props.rs` | Panics and broken invariants on generated input: spans inside the text, on char boundaries, sorted, non-overlapping; valid link indices; highlight ranges for every language; LaTeX italic ranges |
| Spec examples | `crates/mdview-core/tests/spec.rs`, `data/` | The same invariants on all CommonMark 0.31.2 and GFM examples, plus block counts against the spec's HTML |
| Pure app logic | `src/tabs.rs`, `src/links.rs`, `src/cli.rs`, `src/rows.rs`, `src/scroll.rs` | Tab dedupe and active tab after closing; link routing and percent decoding; argument parsing and the socket message format; row splitting, code chunking and highlight slicing; wheel glides, flings, the room to unmeasured rows and scrollbar geometry |
| Image HTTP | `src/http.rs`, `src/viewer/app_tests.rs` | Loopback downloads, redirects, HTTP errors, and the viewer requesting URL images |
| Settings | `src/viewer/settings.rs`, `src/viewer/app_tests.rs` | Preferences, theme previews, shortcut recording, numbered tabs with and without Vim, and Vim key routing in both views |
| Vim | `src/viewer/vim.rs`, `src/viewer/vim/motion.rs` | Grapheme movement, line numbers, operators, repeat, visual ranges and commands |
| Theme | `src/theme.rs` | Contrast of every color on its background in both themes (see [Theme contrast](#theme-contrast)) |
| Graphics | `src/graphics/tests.rs`, `tests/golden/math/` | Display math against golden images; SVG rasterization size caps and cache keys; bad math input gives an error, not a panic |
| Viewer | `src/viewer.rs`, `src/viewer/app_tests.rs` | Tabs, actions, live reload (on a fake clock) and what it keeps (the section in view, a shortened paragraph shown, local images read again), scrolling (key, touchpad and wheel scrolls never crossing unmeasured rows after a reload or jump, split code blocks scrolling sideways together, a vertical wheel over code, deterministic wheel glides and flings, dragging the scrollbar), anchors, link clicks, image clicks and animated images, and drawing the stress document in light and dark |
| Optional PDF | `crates/mdeditor-pdf/src/layout.rs`, `crates/mdeditor-pdf/src/fonts.rs`, `crates/mdeditor-pdf/src/media.rs`, `crates/mdeditor-pdf/tests/cli.rs`, `src/viewer/export.rs` | Real PDF exports, literal text, image sizing, bundled/system font fallback, CLI options, missing or failing helpers and atomic replacement |
| Binary | `tests/cli.rs` | `--help`, the warm path (paths sent to a running instance), stale sockets; with `MDVIEW_E2E=1`, real windows for every example and odd inputs |
| Docs | `tests/docs_sync.rs` | Key bindings missing from the README or `--help`, broken links and anchors, paths that no longer exist |
| Guards | `scripts/guards/` | New runtime dependencies, binary growth over 3%, `crates/gpui` out of sync with its patch |

The core crate has its own guide with more detail:
[crates/mdview-core/tests/README.md](../crates/mdview-core/tests/README.md).

## When a change is intended

Expected outputs are recorded in files. When you change behavior on purpose,
update them, then **read the diff**: a snapshot records what the code
*should* do, so accepting one blindly turns a bug into the expected result.

| What changed | How to update |
| --- | --- |
| Parser, highlighter or LaTeX output | `cargo insta test -p mdview-core --review` (or `INSTA_UPDATE=always cargo test -p mdview-core`, then `git diff`) |
| Display math images | `UPDATE_GOLDEN=1 cargo test -p mdview graphics`, then look at the changed PNGs in `tests/golden/math/`. On a failure, the actual image and a diff are written to `target/golden-failures/math/` |
| Runtime dependencies or the GPUI patch | `scripts/check.sh --bless`, with startup numbers in the commit message |
| Binary size | `scripts/check.sh --release --bless`, with startup numbers in the commit message |
| A theme color | Update the pinned contrast value in `src/theme.rs` |

## Rules for changes

- **Bug fixes start with a test** that fails without the fix. Commit the test
  with the fix.
- **New features come with tests.** New syntax gets a fixture in
  `crates/mdview-core/tests/fixtures/`. A new highlighter language gets a
  sample in `code/` and an entry in `common/langs.rs`. New app logic goes in a
  pure function or type with unit tests, as in `tabs.rs` or `links.rs`, not
  only inside a GPUI view.
- **Don't weaken a test to make it pass.** Don't delete a test, loosen an
  assertion, or bless a snapshot without explaining why in the commit message.
- **Proptest failures are saved** in `props.proptest-regressions` next to
  `props.rs`. Commit that file with the fix.

## Theme contrast

`src/theme.rs` checks the WCAG contrast ratio of each color on the background
it's drawn on. Goals: 4.5 for text and syntax tokens, 3.0 for muted text,
callout titles and UI marks. Some colors from Zed's One Light/Dark palettes
fall short today (several light-theme syntax tokens, the light link color,
light muted text on hover). They're pinned at their current value with a
`TODO(contrast)` note. The test fails if one gets worse, and also when one
starts meeting its goal, so the pin gets removed.

## Window tests

`tests/cli.rs` never opens a window by default. With `MDVIEW_E2E=1` and a
display, it runs `MDVIEW_TRACE_STARTUP=quit mdeditor -n` on every file in
`examples/` and on odd inputs (empty, binary, missing, a directory, an 8 MB
file), and checks a real single-instance handoff:

```sh
MDVIEW_E2E=1 cargo test --test cli      # or: scripts/check.sh --e2e
```

## Deeper checks (not run on every commit)

**Mutation testing** (local only, never in CI) changes the code (for example
`<` to `<=`, or a function body to a default value) and checks that some test
fails. A change that no test notices is logic no test checks. Run it before
you send a change that adds or changes logic:

```sh
scripts/mutants.sh               # only the lines your branch changed (committed)
scripts/mutants.sh --base REF    # changed since REF instead of origin/main
scripts/mutants.sh --all         # everything: about an hour, for rare audits
```

Timings on a 12-core laptop: a change in `mdview-core` takes seconds. A change
in `src/` or `crates/mdeditor-pdf/` compiles only the affected crate using the
`ci` profile (unoptimized dependencies, no debug info) in the script's scratch
worktree under `~/.cache/mdeditor-mutants` (or reuses an existing `target/ci`
directory when `CARGO_TARGET_DIR` is set), skipping unrelated workspace crates
on every mutant. The script never touches your working tree, and it caps each
process with `ulimit -v`, because some mutants turn a loop into one that
allocates without end. Run raw `cargo mutants` only through the script.

When a mutant survives, add a test that fails for it. If it really can't
change any output (an *equivalent* mutant), exclude it in the workspace-root
[`.cargo/mutants.toml`](../.cargo/mutants.toml) with the reason. Each
exclusion there names one reviewed mutation; revisit the reasoning when you
change that code. cargo-mutants 27.1 has a bug where struct-field deletions
ignore `exclude_re`, so it may still report those excluded ones.

**Coverage:** `cargo llvm-cov -p mdview-core --html` (the report goes to
`target/llvm-cov/html`).

**Fuzzing:** three libFuzzer targets (`parse`, `highlight`, `latex`) check
the same invariants as the property tests. See
[fuzz/README.md](../fuzz/README.md).

**Startup:** `scripts/startup-bench.sh --ref origin/main` builds `main` in a
worktree outside the repo and compares it with `./target/release/mdeditor`.
`scripts/startup-bench.sh OLD NEW` compares two binaries. The output can be
pasted into a commit message. See [startup.md](startup.md).

## Preview memory on Linux

Compare two release binaries in a graphical session with a systemd user
manager and cgroup v2. Keep the window size, display scale, zoom and fonts
the same for both builds.

```sh
scripts/memory-bench.sh OLD_BIN NEW_BIN examples/demo.md
scripts/memory-bench.sh OLD_BIN NEW_BIN docs/architecture.md
```

The script warms up each binary once, alternates launch order and reports
medians in KiB. It samples each fresh instance one second after launch.
Increase `SETTLE` (seconds) if diagrams are still rendering, or set `RUNS`
to collect more than five samples per build.

Use the **cgroup** column for the total memory charged to each instance.
On integrated GPUs this can include driver buffers outside the process's
resident set (**RSS**). **PSS** divides shared pages among processes.
The columns overlap, so adding them would double-count memory.

These five-run medians compare `774507a` with `02360db` on Intel i915
under Wayland at 945 × 1025. The results depend on the GPU and window size.

| Document | Cgroup before | Cgroup after | RSS before | RSS after |
| --- | ---: | ---: | ---: | ---: |
| Short note | 90.6 MiB | 57.0 MiB | 39.2 MiB | 39.0 MiB |
| `examples/demo.md` | 99.7 MiB | 65.3 MiB | 43.8 MiB | 43.8 MiB |
| `README.md` | 99.5 MiB | 69.6 MiB | 42.1 MiB | 41.9 MiB |
| `docs/architecture.md` | 233.9 MiB | 81.0 MiB | 87.9 MiB | 57.5 MiB |

The [smaller Vulkan pools](gpui-fork.md#vulkan-allocations) account for
most of the savings on ordinary files. The architecture document also
benefits from smaller diagram bitmaps, which reduce RSS.

## CI

`.github/workflows/ci.yml` runs on pushes to `main` and on pull requests. To
keep Actions compute low, CI builds with the `ci` cargo profile (unoptimized
dependencies, no debug info) and runs one Linux job
(`test`) that installs system libraries and the Rust toolchain in parallel and
reuses a single runner and build cache for formatting, guards, clippy and all
headless tests:

- **test:** `scripts/check.sh --profile ci` (fmt, guards,
  `cargo clippy --workspace --all-targets -D warnings`, and every headless
  test). Linux real-window tests run locally via `scripts/check.sh --e2e`. The
  Windows job checks GPU presentation and captures desktop evidence.

To reproduce a CI failure locally: `scripts/check.sh --profile ci`.

The Rust version is pinned in `rust-toolchain.toml`, for CI and local builds
alike. Bump it in its own commit. Build caches are saved only from `main`:
pull requests restore `main`'s cache but don't save their own, so they can't
push it out of GitHub's 10 GB per-repository cache limit.

The Windows job runs on manual runs, on release tags, and on pull requests or
pushes to `main` that change one of:
`src/platform/`, `crates/gpui/`, `patches/`, `packaging/`,
`scripts/validation/`, `assets/icon.*`, `build.rs`, `rust-toolchain.toml`,
`Cargo.lock`, any `Cargo.toml`, `tests/windows_cli.rs`, `.gitattributes`,
the `ci` and `windows` workflows, or Windows-specific `cfg`/`Win32` lines in
`src/` or `crates/`. If a change still needs a Windows check without touching
those paths, start the CI workflow by hand on the branch (Actions → CI → Run
workflow).

Mutation testing is deliberately not in CI (it's slow); see above.

The portable core also runs on the native Windows CI runner. Unix
socket integration tests remain Unix-specific; OS-specific byte paths, symlinks,
and FIFO tests are gated individually so shared viewer tests remain portable.
Git attributes preserve LF source/snapshot inputs on Windows; the deliberate
CRLF fixture is exempt so newline handling remains tested without changing
expected snapshots.

Windows runs the full headless workspace suite and clippy, builds an optimized
DirectX executable (`fast-release` without LTO in CI, full LTO `release` on
release tags) and smoke-tests the actual installer (install, upgrade,
installed help, uninstall). `tests/windows_cli.rs` tests binary handoff to a
real named pipe; transport tests cover malformed frames and UTF-16 paths.
Windows API crates are target-specific and already present in GPUI's tree;
the Linux runtime dependency snapshot is unchanged.

Named-pipe clients wait for delivery acknowledgement, covering connections
that arrive before the server begins accepting. Headless viewer fixtures use
normalized paths like production startup. Modification-time tests respect
Windows' 100 ns SystemTime precision while retaining 1 ns checks on Unix.

macOS checks run locally on Apple Silicon. Shared headless
lifecycle tests cover reusing a window, recreating a closed window with files,
and reopening an empty window. URL event tests cover escaped and Unicode
Finder paths and reject non-file URLs. Native desktop testing remains required
for Finder/Dock integration, menus, themes, GPU presentation and startup.

The Unix handoff tests send names with newlines, a trailing `\r` and non-UTF-8
bytes through the real binary, and decode its frames independently of the app.
Unix transport unit tests (`src/platform/unix.rs`) race a dozen simultaneous
launches against one stale socket and expect exactly one server, check that
`cleanup()` leaves a socket it didn't bind, that the fallback directory is
0700 and the socket 0600, that symlinked, foreign-owned or group/other
accessible directories are refused, and that stalled, trickling and oversized
clients neither hang nor block the listener. Tests that change the environment re-run
the test binary on a single test, so they can't race the others.
The Unix transport has a GUI-free stale-socket replacement test on Linux and
macOS. The binary test expecting startup to fail without DISPLAY is Linux-only:
macOS has native windowing and does not use DISPLAY. IPC integration tests use
subprocess and channel deadlines, avoiding macOS socket-timeout errors when an
empty client has already disconnected.

The documentation checker represents repository paths with `/` on every OS,
so Rust filename/suffix checks match Markdown references on Windows too.

## Native validation evidence

`scripts/validation/native_gui.py BINARY` requires a Windows or macOS desktop.
It launches the optimized app five times through the existing first-frame
trace, checks real instance handoff, and captures light/dark desktop evidence.
The Windows job uploads logs, timings and screenshots as `native-gui-windows` even when
the GUI check fails. A runner without usable graphics or screen access fails
validation; that is not treated as a successful or skipped desktop test.
Screenshots need visual inspection before claiming rendering quality.

Event-registration hooks exercise the same Finder/Dock registration and
delivery closures as production without requiring an OS event loop. These
checks complement real native events; they do not claim to test LaunchServices
or the GPU themselves.

Native Windows capture also checks the window frame against the desktop work
area, so an off-screen title bar cannot pass solely because rendering succeeds.
