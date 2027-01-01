# The vendored GPUI (`crates/gpui`)

mdview uses its own copy of [GPUI](https://crates.io/crates/gpui) 0.2.2. The
copy lives in `crates/gpui` and replaces the crates.io version through
`[patch.crates-io]` in the root `Cargo.toml`. It's identical to upstream
except for three startup fixes and twelve follow-up patches.

- Every change is marked in the code with a `// mdview:` comment.
- `patches/gpui-0.2.2-startup.patch` holds the full diff against upstream.
- `crates/gpui/MDVIEW.md` holds short notes plus the measurements.

## Why vendor it

GPUI is the right base: it's GPU-rendered, fast and battle-tested in Zed. But
the published crate does avoidable work at startup. Keeping our own copy lets
us fix that today. The fixes are small and self-contained, so they could also
be sent upstream to Zed.

## The three fixes

```mermaid
flowchart TB
    subgraph Before["Upstream 0.2.2"]
        direction TB
        a1["connect to Wayland"] --> a2["fonts ~16 ms"] --> a3["Vulkan ~20 ms"]
        a3 --> a4["surface"] --> a5["8 pipelines, one by one (transparent)"]
        a5 --> a6["set opaque → destroy and rebuild all 8 pipelines"]
    end
    subgraph After["mdview"]
        direction TB
        b0["spawn: Vulkan init"] --> b1["connect to Wayland"] --> b2["fonts ~16 ms"]
        b2 --> b3["join Vulkan (~5 ms left)"]
        b3 --> b4["surface"] --> b5["8 pipelines in parallel (already opaque)"]
    end
```

| # | Problem | Fix | Files |
| --- | --- | --- | --- |
| 1 | The Wayland renderer always starts with `transparent: true`. Window setup then switches an opaque, server-decorated window to opaque, and `update_transparency` destroys and rebuilds every pipeline. | `WindowParams` carries `window_decorations` and `window_background`, so the renderer starts with the final transparency. | `platform.rs`, `window.rs`, `platform/linux/wayland/window.rs`, `platform/mac/window.rs` (just `..` in a destructuring pattern) |
| 2 | `BladePipelines::new` compiles 8 pipelines one after another. | `std::thread::scope` with one thread per pipeline. Vulkan pipeline creation is thread-safe. | `platform/blade/blade_renderer.rs` |
| 3 | Vulkan init runs after font loading, on the same thread. | `BladeContext::new` runs on its own thread from the start of `WaylandClient::new` / `X11Client::new`, and is joined where the context used to be created. | `platform/linux/wayland/client.rs`, `platform/linux/x11/client.rs` |
| 4 | Untyped `0.0` / `1.0` literals in `taffy.rs` trigger a future-incompat warning. | Explicit `0.0_f32` / `1.0_f32` suffixes. | `taffy.rs` |
| 5 | `PathPromptOptions` has no initial directory, so `Ctrl+O` opens in the portal/OS default folder. | Add `directory: Option<PathBuf>` and pass it to the native open dialog on Linux, macOS and Windows. | `platform.rs`, `platform/linux/platform.rs`, `platform/mac/platform.rs`, `platform/windows/platform.rs` |
| 6 | Wayland drops `wl_pointer.axis_stop`, so nothing tells an app when a touchpad scroll ends, and kinetic scrolling is the client's job on Wayland. GPUI's `List` always scrolls on wheel events itself, and doesn't say how many items it has measured. | A vertical `axis_stop` from a finger becomes a zero-delta `ScrollWheelEvent` with `TouchPhase::Ended`. `List::without_scroll_wheel()` lets the view scroll it, and `ListState::measured_before(n)` returns the measured count and height of the first `n` items. | `platform/linux/wayland/client.rs`, `elements/list.rs` |
| 7 | The test platform panics in `prompt_for_paths` and ignores `activate`, so tests can't cover the Open dialog or app activation. | Queue path prompts (`pending_paths_prompts`, `simulate_paths_selection`) and record activations (`activations`). Test support only. | `platform/test/platform.rs`, `app/test_context.rs` |
| 8 | A scroll offset restored after a reset (or kept while the item shrank) can be past the end of the item at the scroll top, which is then drawn above the viewport. | When the scroll-top item is measured and the offset is at or past its end, the list starts at the item's top; `scroll_to_reveal_item` uses `Bias::Right` so exact row boundaries normalize to the next row at offset 0. | `elements/list.rs` |
| 9 | `App::remove_asset` drops a cached image without returning it, so its texture stays in the sprite atlas. | `App::take_asset` removes an asset and returns it if it had loaded (never starting a load), for `App::drop_image`. | `app.rs` |
| 10 | `CosmicTextSystem` eagerly mmaps every face in a family, keeps duplicate CPU glyph bitmaps in `swash_cache`, and triggers a linear scan of dozens of unrelated fonts for `"Noto Sans Symbols 2"` glyphs; `LinuxDispatcher` spawns a worker thread per CPU core; `BladeRenderer` eagerly allocates full-window MSAA path render targets. | Match against `fontdb` metadata and load only the winning face, alias `"Noto Sans Symbols2"` and evict excess probed fallback fonts, move bitmaps out of `swash_cache`, cap Linux workers at 4, and allocate path intermediate/MSAA textures lazily on first path draw. | `platform/linux/text_system.rs`, `platform/linux/dispatcher.rs`, `platform/blade/blade_renderer.rs` |
| 11 | An X11 appearance callback can redraw a window and borrow the client again to set the cursor. | Collect the window handles first and release the client borrow before invoking callbacks. | `platform/linux/x11/client.rs` |
| 12 | The image crate's AVIF encoder cannot decode Preview images. | Decode still images with avif-decode on the existing background loader and convert them to the usual BGRA frames. | `Cargo.toml`, `elements/img.rs` |
| 13 | Drag-selecting out of a paragraph containing a link leaves `InteractiveText`'s `mouse_down_index` stuck because `MouseUpEvent` only cleared it while `hitbox.is_hovered(window)` was true. | Always clear `mouse_down` and refresh on `MouseUpEvent` in `DispatchPhase::Bubble`, gating only `click_listener` on `hitbox.is_hovered(window)`. | `elements/text.rs` |
| 14 | A 1024 × 1024 color atlas costs four times as much as the glyph atlas, even for a few icons. | Start color pages at 512 × 512, extending each dimension to fit the requested image. | `platform/blade/blade_atlas.rs` |
| 15 | `BladePipelines::new` eagerly compiles all 8 pipelines even when `shadows`, `paths`, and `surfaces` are never drawn; `ELEMENT_ARENA` starts at 1 MiB; `image` default features bundle unused encoders and exotic codecs (`ravif`/`rav1e`, `exr`, `qoi`, etc.). | Compile only the 4 core pipelines at window open and defer `shadows`, `path_rasterization`, `paths`, and `surfaces` to first draw; start `ELEMENT_ARENA` at 128 KiB; trim `image` features to `png`, `jpeg`, `gif`, `webp`, `bmp`, `ico`, and `tiff`. | `platform/blade/blade_renderer.rs`, `window.rs`, `Cargo.toml` |

## Vulkan allocations

Blade 0.7.1 chooses `gpu_alloc::Config::i_am_prototyping()` internally.
Each memory type gets its own pool on first use. An 8 MiB minimum per pool
is expensive for a text editor with small frame and upload buffers.
The workspace patches the same gpu-alloc 0.6.2 release in
[crates/gpu-alloc](../crates/gpu-alloc/MDVIEW.md). Small requests share
pools starting at 256 KiB. Requests of 1 MiB and above get their own
allocation, avoiding power-of-two rounding and a spare block of the same size.
The allocator still checks the device's memory types and allocation limits.

On Linux, run `scripts/memory-bench.sh OLD_BIN NEW_BIN examples/demo.md`
and repeat with `docs/architecture.md` for a large diagram. Process RSS
includes shared libraries. On integrated GPUs, the kernel can charge the
app for driver buffers outside RSS. The benchmark reports those counters
separately. See [Preview memory on Linux](testing.md#preview-memory-on-linux)
for the measurement setup and results.

## Changing the vendored crate

- Keep changes minimal, and mark each one with `// mdview: <why>`.
- Prefer changes that could go upstream. Avoid mdview-specific behavior inside
  GPUI; put that in `src/` instead.
- After any change, regenerate the patch and update `crates/gpui/MDVIEW.md`:

```sh
UP=$(ls -d ~/.cargo/registry/src/index.crates.io-*/gpui-0.2.2)   # needs `cargo fetch` once
diff -ru -x Cargo.lock -x .cargo_vcs_info.json -x MDVIEW.md "$UP" crates/gpui \
  | sed "s#$UP#gpui-0.2.2#; s#crates/gpui#gpui-0.2.2-mdview#" \
  > patches/gpui-0.2.2-startup.patch
```

To get the pristine upstream source when it isn't in the cargo cache: add
`gpui = "=0.2.2"` to a scratch crate and run `cargo fetch`, or download it from
`https://crates.io/api/v1/crates/gpui/0.2.2/download` (it's a `.tar.gz`).

## Upgrading GPUI

```mermaid
flowchart LR
    A["Fetch new gpui X.Y.Z"] --> B["Copy it into crates/gpui"]
    B --> C["Apply patches/ with patch -p1"]
    C --> D{"Applies cleanly?"}
    D -->|no| E["Re-apply each fix by hand<br/>(use the // mdview: comments as a guide)"]
    D -->|yes| F["cargo build --release"]
    E --> F
    F --> G["Measure startup (startup.md)"]
    G --> H["Regenerate the patch, update MDVIEW.md, commit"]
```

1. Check whether upstream already fixed any of the three problems. If so, drop
   that fix.
2. Update the version in `Cargo.toml`. Keep `[patch.crates-io]` pointing at
   `crates/gpui`.
3. Re-check `libc`. GPUI 0.2.2 pulls in `xattr 0.2.3`, which doesn't compile
   with `libc 0.2.191`, so `Cargo.lock` pins `libc` to 0.2.189. If
   `cargo update` breaks the build with `cannot find value ENOATTR`, run
   `cargo update -p libc --precise 0.2.189`.

## Known issues

- With Rust 1.99, `cargo clippy` / `cargo build` show a future-incompatibility
  warning in GPUI's grid layout code (`length(0.0)`, `fr(1.0)`: "falling back
  to `f32`"). It comes from upstream and is harmless today, but a future Rust
  release will turn it into an error. If that happens before upgrading GPUI,
  the fix is to write the literals as `0.0_f32` / `1.0_f32` (and mark the
  change with `// mdview:`).
