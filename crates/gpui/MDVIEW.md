# Vendored GPUI 0.2.2 — mdview changes

This is `gpui` 0.2.2 from crates.io (Apache-2.0, © Zed Industries). mdview
uses it through `[patch.crates-io]` in the top-level `Cargo.toml`. The full
diff against upstream is in `patches/gpui-0.2.2-startup.patch`. Every change is
marked in the code with a `// mdview:` comment.

## 1. Don't build the render pipelines twice

`platform/linux/wayland/window.rs`, `platform.rs`, `window.rs`,
`platform/mac/window.rs`

Upstream always creates the Wayland renderer with `transparent: true`. While
the window is being set up, `request_decorations` / `set_background_appearance`
call `update_window`. For an opaque window with server-side decorations, that
switches the surface to opaque, and `BladeRenderer::update_transparency` throws
every pipeline away and compiles them all again.

`WindowParams` now carries `window_decorations` and `window_background`, so the
renderer starts with the transparency it will end up with.

## 2. Compile the pipelines in parallel

`platform/blade/blade_renderer.rs`

`BladePipelines::new` builds its 8 render pipelines on scoped threads.
Pipeline creation in Vulkan is thread-safe, and it's the most expensive part of
opening a window when the shader cache is cold (and every time on software
rasterizers).

## 3. Overlap Vulkan init with font loading

`platform/linux/wayland/client.rs`, `platform/linux/x11/client.rs`

`BladeContext::new()` (Vulkan instance and device) runs on its own thread from
the start of client construction. Meanwhile the main thread connects to the
display and builds the font database (`cosmic_text::FontSystem::new()` scans
every system font). The two are joined where the context used to be created.

## 4. Build fix: typed float literals

`taffy.rs`

`to_grid_repeat` passed `0.0` and `1.0` where the type is only inferred
through `From<f32>`. rustc warns that this fallback to `f32` is being
phased out and will become a hard error
([#154024](https://github.com/rust-lang/rust/issues/154024)), so the
literals are now `0.0_f32` and `1.0_f32`. No behavior change.

## 5. Initial directory for the open-file dialog

`platform.rs`, `platform/linux/platform.rs`, `platform/mac/platform.rs`,
`platform/windows/platform.rs`

Upstream `PathPromptOptions` has no field for a starting directory, so
`prompt_for_paths` leaves the OS file picker to choose its own default folder
(often `/` or `~` on Linux portals). `PathPromptOptions` now carries
`directory: Option<PathBuf>`, wired to `OpenFileRequest::current_folder` on
Linux, `NSOpenPanel::setDirectoryURL` on macOS, and `IFileOpenDialog::SetFolder`
on Windows (matching `prompt_for_new_path`).

## 6. Hooks for smooth and kinetic scrolling

`platform/linux/wayland/client.rs`, `elements/list.rs`

Wayland leaves kinetic (fling) scrolling to clients, but upstream ignores
`wl_pointer.axis_stop`, so an app can't tell when the fingers left the
touchpad. A finger `axis_stop` on the vertical axis is now sent, after the
frame's other scroll events, as a `ScrollWheelEvent` with a zero `Pixels`
delta and `TouchPhase::Ended`. A horizontal stop is ignored: in a diagonal
swipe it can come while the fingers still scroll vertically.

`List::without_scroll_wheel()` skips the list's own wheel listener, so a view
can animate the scroll itself with `ListState::scroll_by`.
`ListState::measured_before(n)` returns how many of the first `n` items are
measured and their height, so a scrollbar can estimate the rest. No startup
cost: nothing runs until a scroll event or a scrollbar is drawn.

## 7. Test hooks for open dialogs and app activation

`platform/test/platform.rs`, `app/test_context.rs`

Upstream `TestPlatform::prompt_for_paths` panics and `activate` does nothing,
so headless tests can't cover an Open dialog or check that the app comes to
the front. `prompt_for_paths` now queues the prompt with its options, like
`prompt_for_new_path` does; `TestAppContext::pending_paths_prompts` counts the
unanswered ones and `simulate_paths_selection` answers the oldest.
`activate` records its argument, read back with `TestAppContext::activations`.
Test support only: release builds don't compile any of it.

## 8. Clamp a stale offset into the scroll-top item

`elements/list.rs`

`ListState::scroll_to` keeps any `offset_in_item`, and `layout_items` drew the
item at the scroll top shifted up by it, even when the item turned out
shorter than the offset: the item was then above the viewport although it
was still the scroll top. That happens when an offset is restored after a
`reset` (mdview reloading a file whose paragraph at the top got shorter), or
after the item shrank (a width change). When the scroll-top item is measured
and the offset is at or past its end, `layout_items` now starts at the item's
top. `scroll_to_reveal_item` also seeks with `Bias::Right` (matching
`StateInner::scroll`) so exact row boundaries normalize to the next item at
offset 0 instead of the previous item at `offset == height`. Offsets reached by
scrolling are always inside their item, so they're unaffected. Tested in
mdview's `src/viewer/app_tests.rs`
(`list_starts_at_the_top_of_an_item_shorter_than_the_offset`).

## 9. Take an asset out of the cache

`app.rs`

`App::remove_asset` drops a cached asset without returning it, so an image
removed from the cache (to read a changed file again) kept its texture in
the sprite atlas. `App::take_asset` removes it and returns it if it had
finished loading, without starting a load the way `fetch_asset` would, so
the caller can free the texture with `App::drop_image`.

## 10. Reduce Linux font, worker, and path-texture memory

`platform/linux/text_system.rs`, `platform/linux/dispatcher.rs`,
`platform/blade/blade_renderer.rs`

Four changes cut steady-state CPU and GPU memory without changing visual output:

- **Lazy per-face font loading (`platform/linux/text_system.rs`)**: upstream
  `CosmicTextSystem::load_family` loads and mmaps every face in a font family
  (all 12 weights/styles of Noto Sans, all 6 of Noto Sans Mono) on the first
  lookup. `font_id` now matches against `fontdb::FaceInfo` metadata first and
  mmaps/parses only the single winning face, caching per requested face.
- **Symbols fallback alias and unused probed-font eviction
  (`platform/linux/text_system.rs`)**: `cosmic-text` 0.14's Unix
  `common_fallback` spells `"Noto Sans Symbols 2"` without the space
  (`"Noto Sans Symbols2"`), causing missing symbols like `✓` to fall through to
  a linear scan that mmaps and caches dozens of unrelated system fonts (~12 MiB
  for a single glyph). `CosmicTextSystem::new` registers the spaceless alias on
  `"Noto Sans Symbols 2"` faces, and `layout_line` evicts excess unused
  probed-fallback faces from `font_system`'s cache and unshares their mmaps.
- **No duplicate CPU glyph bitmap cache (`platform/linux/text_system.rs`)**:
  `raster_bounds` borrows the `SwashImage` instead of cloning its bitmap, and
  `rasterize_glyph` moves the bitmap out of `swash_cache.image_cache` instead of
  retaining a permanent CPU copy alongside the GPU sprite atlas.
- **Capped background worker pool (`platform/linux/dispatcher.rs`)**: caps
  `LinuxDispatcher`'s worker pool at `available_parallelism().min(4)` instead of
  spawning one thread (and per-thread glibc malloc arena) per hardware thread.
- **Lazy path intermediate textures (`platform/blade/blade_renderer.rs`)**:
  `path_intermediate_texture` and `path_intermediate_msaa_texture` (full-window
  4x MSAA render targets, tens of MiB on HiDPI displays) are allocated on first
  `PrimitiveBatch::Paths` draw instead of unconditionally at window creation
  and resize.

## Measurements

Time from `main()` to the first frame submitted and presented. Medians;
release build, Intel Iris Xe, niri.

| Vulkan driver        | upstream | with these changes |
| -------------------- | -------: | -----------------: |
| Intel (ANV)          |  ~105 ms |             ~89 ms |
| lavapipe (software)  |  ~159 ms |            ~103 ms |

Breakdown with all three changes on ANV:

| Phase                                      | Time      |
| ------------------------------------------ | --------- |
| Font database, overlapped with Vulkan init | ~16 ms    |
| Remaining wait for Vulkan                  | ~5–7 ms   |
| Surface + pipelines                        | ~9–13 ms  |
| First layout (text shaping + glyphs)       | ~20–25 ms |
| First GPU frame acquire + present          | ~25 ms    |

## X11 appearance changes and AVIF

In `platform/linux/x11/client.rs`, copy the window handles before delivering
an appearance event. A synchronous redraw may update the cursor and borrow
the client again.

In `elements/img.rs`, decode AVIF stills in the existing asynchronous image
loader, including HEIF containers listing AVIF as a compatible brand.
`Cargo.toml` adds avif-decode without its CLI feature because the
existing image features only support encoding AVIF. The rav1d backend
requires NASM at build time on x86 and x86-64.

## 13. Clear `InteractiveText` mouse-down state on out-of-bounds mouse-up

`elements/text.rs`

`InteractiveText::paint` previously cleared `mouse_down` on `MouseUpEvent` only
when `hitbox.is_hovered(window)` was true. Drag-selecting out of a paragraph
that contains a link therefore left `mouse_down_index` stuck at the old drag
start, breaking the next link click in that paragraph. `MouseUpEvent` now
always clears `mouse_down` and refreshes during `DispatchPhase::Bubble`, while
still invoking `click_listener` only when `hitbox.is_hovered(window)` is true.

## 14. Fit color atlas pages to small images

`platform/blade/blade_atlas.rs`

Both atlas formats now start at 1 MiB of pixel data per page. Glyphs keep
1024 × 1024 single-channel pages. Color images use at least 512 × 512
four-channel pixels. Larger images expand either dimension as needed,
and the shader reads the actual texture dimensions. Tile resolution,
upload data and the glyph batching capacity stay unchanged.

## 15. Lazy Blade pipelines, smaller element arena, and trimmed image codecs

`platform/blade/blade_renderer.rs`, `window.rs`, `Cargo.toml`

Three changes reduce memory footprint, startup shader work, and binary size
while keeping GPU rendering unchanged:

- **Lazy Blade pipelines (`platform/blade/blade_renderer.rs`)**: `BladePipelines::new`
  compiles the four core pipelines (`quads`, `underlines`, `mono_sprites`,
  `poly_sprites`) in parallel and defers rarely-used pipelines (`shadows`,
  `path_rasterization`, `paths`, `surfaces`) until their first draw, avoiding
  extra Vulkan pipeline allocations and shader-compiler threads at startup.
- **Smaller element arena (`window.rs`)**: lowers `ELEMENT_ARENA`'s initial
  chunk size from 1 MiB to 128 KiB (growing automatically when a frame needs
  more).
- **Trimmed `image` crate codecs (`Cargo.toml`)**: enables only the standard
  raster decoders (`png`, `jpeg`, `gif`, `webp`, `bmp`, `ico`, `tiff`) alongside
  `avif-decode`, dropping unused encoders and exotic codecs (`ravif`/`rav1e`,
  `exr`, `hdr`, `qoi`, `pnm`, `tga`, `dds`, `ff`) from the shipped binary.
