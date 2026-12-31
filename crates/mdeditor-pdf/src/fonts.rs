//! Zero-copy bundled font tables, on-demand system font discovery, glyph lookup,
//! text shaping and Mermaid font measurement.
use fontdb::{Database, Family, ID, Query, Source, Style, Weight};
use krilla::text::{Font as KrillaFont, GlyphId, KrillaGlyph};
use rustybuzz::{Direction, Script, ShapePlan, UnicodeBuffer};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

thread_local! {
    static SHAPE_BUFFER: RefCell<Option<UnicodeBuffer>> = const { RefCell::new(None) };
}

pub const DEFAULT_BODY_FONT: &str = "Libertinus Serif";
pub const DEFAULT_MONO_FONT: &str = "DejaVu Sans Mono";

struct StaticBytes(&'static [u8]);

impl AsRef<[u8]> for StaticBytes {
    fn as_ref(&self) -> &[u8] {
        self.0
    }
}

struct BundledFace {
    family: &'static str,
    bold: bool,
    italic: bool,
    raw: &'static [u8],
}

impl BundledFace {
    const fn new(family: &'static str, bold: bool, italic: bool, raw: &'static [u8]) -> Self {
        Self {
            family,
            bold,
            italic,
            raw,
        }
    }

    fn shared(&self) -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        Arc::new(StaticBytes(self.raw))
    }
}

static BUNDLED_FACES: [BundledFace; 8] = [
    BundledFace::new(
        DEFAULT_BODY_FONT,
        false,
        false,
        include_bytes!(concat!(env!("OUT_DIR"), "/LibertinusSerif-Regular.otf")),
    ),
    BundledFace::new(
        DEFAULT_BODY_FONT,
        true,
        false,
        include_bytes!(concat!(env!("OUT_DIR"), "/LibertinusSerif-Bold.otf")),
    ),
    BundledFace::new(
        DEFAULT_BODY_FONT,
        false,
        true,
        include_bytes!(concat!(env!("OUT_DIR"), "/LibertinusSerif-Italic.otf")),
    ),
    BundledFace::new(
        DEFAULT_BODY_FONT,
        true,
        true,
        include_bytes!(concat!(env!("OUT_DIR"), "/LibertinusSerif-BoldItalic.otf")),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        false,
        false,
        include_bytes!(concat!(env!("OUT_DIR"), "/DejaVuSansMono.ttf")),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        true,
        false,
        include_bytes!(concat!(env!("OUT_DIR"), "/DejaVuSansMono-Bold.ttf")),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        false,
        true,
        include_bytes!(concat!(env!("OUT_DIR"), "/DejaVuSansMono-Oblique.ttf")),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        true,
        true,
        include_bytes!(concat!(env!("OUT_DIR"), "/DejaVuSansMono-BoldOblique.ttf")),
    ),
];

fn find_bundled(family: &str, bold: bool, italic: bool) -> Option<&'static BundledFace> {
    BUNDLED_FACES.iter().find(|face| {
        face.family.eq_ignore_ascii_case(family) && face.bold == bold && face.italic == italic
    })
}

pub fn is_bundled_family(family: &str) -> bool {
    family.eq_ignore_ascii_case(DEFAULT_BODY_FONT) || family.eq_ignore_ascii_case(DEFAULT_MONO_FONT)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontStyle {
    pub mono: bool,
    pub bold: bool,
    pub italic: bool,
}

struct LoadedFontInner {
    // Field order guarantees `rb_face` is dropped before `_data`.
    // `_data` owns the Arc-backed bytes whose address stays stable for the
    // lifetime of `LoadedFontInner`, and `'static` is never exposed externally.
    rb_face: rustybuzz::Face<'static>,
    _data: Arc<dyn AsRef<[u8]> + Send + Sync>,
    ascii_advance_em: [f32; 128],
    ascii_has_glyph: [bool; 128],
    latin_ltr_plan: OnceLock<ShapePlan>,
    common_ltr_plan: OnceLock<ShapePlan>,
    plans: Mutex<HashMap<(Direction, Script), Arc<ShapePlan>>>,
}

// SAFETY: `rb_face` holds read-only borrows into `_data`, which is `Send + Sync`
// and never mutated; `ShapePlan` and `KrillaFont` are `Send + Sync`.
unsafe impl Send for LoadedFontInner {}
unsafe impl Sync for LoadedFontInner {}

#[derive(Clone)]
pub struct LoadedFont {
    inner: Arc<LoadedFontInner>,
    pub krilla: KrillaFont,
    pub ascent_em: f32,
    pub descent_em: f32,
    pub units_per_em: f32,
    pub strikeout_pos_em: f32,
    pub strikeout_size_em: f32,
}

impl LoadedFont {
    fn from_shared(data: Arc<dyn AsRef<[u8]> + Send + Sync>, index: u32) -> Option<Self> {
        let slice: &[u8] = data.as_ref().as_ref();
        // SAFETY: `data` is an `Arc` whose backing buffer lives on the heap /
        // mmap at a fixed address for as long as `_data` stays alive inside
        // `LoadedFontInner`, and `rb_face` is dropped before `_data`.
        let static_slice: &'static [u8] =
            unsafe { std::slice::from_raw_parts(slice.as_ptr(), slice.len()) };
        let face = ttf_parser::Face::parse(static_slice, index).ok()?;
        let upem = f32::from(face.units_per_em()).max(1.0);
        let ascent_em = f32::from(face.ascender()) / upem;
        let descent_em = f32::from(face.descender()) / upem;
        let (strikeout_pos_em, strikeout_size_em) = face
            .strikeout_metrics()
            .map(|m| {
                (
                    f32::from(m.position) / upem,
                    (f32::from(m.thickness) / upem).max(0.04),
                )
            })
            .unwrap_or((0.28, 0.055));
        let mut ascii_advance_em = [0.0f32; 128];
        let mut ascii_has_glyph = [false; 128];
        for b in 0x20u8..0x7fu8 {
            if let Some(gid) = face.glyph_index(char::from(b))
                && gid.0 != 0
            {
                ascii_has_glyph[b as usize] = true;
                if let Some(adv) = face.glyph_hor_advance(gid) {
                    ascii_advance_em[b as usize] = f32::from(adv) / upem;
                }
            }
        }
        let rb_face = rustybuzz::Face::from_face(face);
        let krilla = KrillaFont::new(data.clone().into(), index)?;
        let inner = Arc::new(LoadedFontInner {
            rb_face,
            _data: data,
            ascii_advance_em,
            ascii_has_glyph,
            latin_ltr_plan: OnceLock::new(),
            common_ltr_plan: OnceLock::new(),
            plans: Mutex::new(HashMap::new()),
        });
        Some(Self {
            inner,
            krilla,
            ascent_em,
            descent_em,
            units_per_em: upem,
            strikeout_pos_em,
            strikeout_size_em,
        })
    }

    #[inline]
    pub fn rb_face(&self) -> &rustybuzz::Face<'_> {
        &self.inner.rb_face
    }

    fn warm_latin_plan(&self) {
        let face = self.rb_face();
        self.inner.latin_ltr_plan.get_or_init(|| {
            ShapePlan::new(
                face,
                Direction::LeftToRight,
                Some(rustybuzz::script::LATIN),
                None,
                &[],
            )
        });
    }

    pub fn has_glyph(&self, ch: char) -> bool {
        if (ch as u32) < 128 {
            return self.inner.ascii_has_glyph[ch as usize];
        }
        self.rb_face().glyph_index(ch).is_some_and(|gid| gid.0 != 0)
    }

    /// Fast horizontal advance estimate in ems for line-breaking measurement.
    pub fn measure_em(&self, text: &str) -> f32 {
        if text.is_ascii() {
            let table = &self.inner.ascii_advance_em;
            return text.bytes().map(|b| table[b as usize]).sum();
        }
        let face = self.rb_face();
        let table = &self.inner.ascii_advance_em;
        let mut adv = 0.0f32;
        for ch in text.chars() {
            if ch == '\u{00ad}' {
                continue;
            }
            if (ch as u32) < 128 {
                adv += table[ch as usize];
            } else if let Some(gid) = face.glyph_index(ch)
                && let Some(h) = face.glyph_hor_advance(gid)
            {
                adv += f32::from(h) / self.units_per_em;
            }
        }
        adv
    }

    pub fn shape_with_cached_plan(
        &self,
        text: &str,
        rtl: bool,
        f: impl FnOnce(&rustybuzz::GlyphBuffer),
    ) {
        let mut buffer =
            SHAPE_BUFFER.with(|slot| slot.borrow_mut().take().unwrap_or_else(UnicodeBuffer::new));
        buffer.push_str(text);
        buffer.guess_segment_properties();
        let dir = if rtl {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        };
        buffer.set_direction(dir);
        let script = buffer.script();
        let face = self.rb_face();

        let output = if dir == Direction::LeftToRight && script == rustybuzz::script::LATIN {
            let plan = self.inner.latin_ltr_plan.get_or_init(|| {
                ShapePlan::new(face, dir, Some(script), buffer.language().as_ref(), &[])
            });
            rustybuzz::shape_with_plan(face, plan, buffer)
        } else if dir == Direction::LeftToRight && script == rustybuzz::script::COMMON {
            let plan = self.inner.common_ltr_plan.get_or_init(|| {
                ShapePlan::new(face, dir, Some(script), buffer.language().as_ref(), &[])
            });
            rustybuzz::shape_with_plan(face, plan, buffer)
        } else {
            let plan = {
                let mut guard = self.inner.plans.lock().unwrap();
                guard
                    .entry((dir, script))
                    .or_insert_with(|| {
                        Arc::new(ShapePlan::new(
                            face,
                            dir,
                            Some(script),
                            buffer.language().as_ref(),
                            &[],
                        ))
                    })
                    .clone()
            };
            rustybuzz::shape_with_plan(face, &plan, buffer)
        };

        f(&output);
        let reused = output.clear();
        SHAPE_BUFFER.with(|slot| {
            *slot.borrow_mut() = Some(reused);
        });
    }

    pub fn shape(&self, text: &str, rtl: bool) -> (Vec<KrillaGlyph>, f32) {
        if text.is_empty() {
            return (Vec::new(), 0.0);
        }
        let upem = self.units_per_em;
        let mut glyphs = Vec::new();
        let mut advance_em = 0.0f32;
        self.shape_with_cached_plan(text, rtl, |output| {
            let positions = output.glyph_positions();
            let infos = output.glyph_infos();
            glyphs.reserve(output.len());

            for i in 0..output.len() {
                let pos = positions[i];
                let start_info = infos[i];
                let start = start_info.cluster as usize;

                let next_cluster = if !rtl {
                    let mut e = i + 1;
                    while e < infos.len() && infos[e].cluster == start_info.cluster {
                        e += 1;
                    }
                    infos
                        .get(e)
                        .map_or(text.len(), |info| info.cluster as usize)
                } else {
                    let mut e = i;
                    while e > 0 && infos[e - 1].cluster == start_info.cluster {
                        e -= 1;
                    }
                    if e > 0 {
                        infos[e - 1].cluster as usize
                    } else {
                        text.len()
                    }
                };
                let end = next_cluster.clamp(start, text.len());
                let x_adv = pos.x_advance as f32 / upem;
                advance_em += x_adv;
                glyphs.push(KrillaGlyph::new(
                    GlyphId::new(start_info.glyph_id),
                    x_adv,
                    pos.x_offset as f32 / upem,
                    pos.y_offset as f32 / upem,
                    pos.y_advance as f32 / upem,
                    start..end,
                    None,
                ));
            }
        });
        (glyphs, advance_em)
    }
}

/// Checks whether the bundled fonts alone cover the requested body/mono
/// families and every distinct non-ASCII character in `text`.
#[cfg(test)]
pub fn embedded_covers(font: &str, mono: &str, text: &str) -> bool {
    if !is_bundled_family(font) || !is_bundled_family(mono) {
        return false;
    }
    let Some(body_raw) = find_bundled(font, false, false).map(|f| f.raw) else {
        return false;
    };
    let Some(mono_raw) = find_bundled(mono, false, false).map(|f| f.raw) else {
        return false;
    };
    let (Ok(body_face), Ok(mono_face)) = (
        ttf_parser::Face::parse(body_raw, 0),
        ttf_parser::Face::parse(mono_raw, 0),
    ) else {
        return false;
    };
    let mut checked = std::collections::HashSet::new();
    for ch in text.chars() {
        if ch.is_ascii() || ch.is_control() || ch == '\u{200b}' || !checked.insert(ch) {
            continue;
        }
        if body_face.glyph_index(ch).is_none_or(|g| g.0 == 0)
            || mono_face.glyph_index(ch).is_none_or(|g| g.0 == 0)
        {
            return false;
        }
    }
    true
}

fn normalize_font_key(s: &str) -> String {
    s.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

fn collect_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = std::env::var_os("SYSTEMROOT") {
            dirs.push(PathBuf::from(root).join("Fonts"));
        } else {
            dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let home = PathBuf::from(home);
            dirs.push(home.join(r"AppData\Local\Microsoft\Windows\Fonts"));
            dirs.push(home.join(r"AppData\Roaming\Microsoft\Windows\Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Network/Library/Fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join("Library/Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            dirs.push(PathBuf::from(xdg).join("fonts"));
        } else if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
        }
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join(".fonts"));
        }
    }
    dirs
}

fn walk_font_dir(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            walk_font_dir(&path, out);
        } else if ft.is_file() || ft.is_symlink() {
            let ext_ok = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                matches!(
                    e,
                    "ttf" | "otf" | "ttc" | "otc" | "TTF" | "OTF" | "TTC" | "OTC"
                )
            });
            if ext_ok {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(normalize_font_key)
                    .unwrap_or_default();
                out.push((path, stem));
            }
        }
    }
}

fn collect_system_font_paths() -> Vec<(PathBuf, String)> {
    let mut paths = Vec::new();
    for dir in collect_font_dirs() {
        if dir.is_dir() {
            walk_font_dir(&dir, &mut paths);
        }
    }
    paths
}

#[derive(Clone, Copy)]
struct PageCoverage {
    bmp_pages: [u64; 4],
    has_non_bmp: bool,
}

impl PageCoverage {
    fn from_face(face: &ttf_parser::Face<'_>) -> Self {
        let mut bmp_pages = [0u64; 4];
        let mut has_non_bmp = false;
        if let Some(cmap) = face.tables().cmap {
            for subtable in cmap.subtables {
                if !subtable.is_unicode() {
                    continue;
                }
                subtable.codepoints(|cp| {
                    if cp < 0x10000 {
                        let page = (cp >> 8) as usize;
                        bmp_pages[page >> 6] |= 1u64 << (page & 63);
                    } else {
                        has_non_bmp = true;
                    }
                });
            }
        }
        Self {
            bmp_pages,
            has_non_bmp,
        }
    }

    fn might_have(&self, ch: char) -> bool {
        let cp = ch as u32;
        if cp < 0x10000 {
            let page = (cp >> 8) as usize;
            (self.bmp_pages[page >> 6] & (1u64 << (page & 63))) != 0
        } else {
            self.has_non_bmp
        }
    }
}

fn fallback_stem_hints(ch: char) -> &'static [&'static str] {
    if unicode_bidi::bidi_class(ch) == unicode_bidi::BidiClass::AL {
        return &["notosansarabic", "notonaskharabic", "dejavusans", "amiri"];
    }
    let cp = ch as u32;
    if matches!(
        cp,
        0x3000..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    ) {
        return &[
            "notosanscjk",
            "notoserifcjk",
            "sourcehan",
            "wqy",
            "droidsansfallback",
            "pingfang",
            "hiragino",
            "yugoth",
            "meiryo",
            "msyh",
            "simsun",
        ];
    }
    if matches!(cp, 0x2000..=0x2BFF | 0x1F000..=0x1FFFF) {
        return &[
            "notosanssymbols2",
            "notosanssymbols",
            "notosansmath",
            "dejavusans",
            "notosans",
            "notoserif",
            "segoeui",
            "applesymbols",
            "symbola",
        ];
    }
    &[
        "notosans",
        "notoserif",
        "dejavusans",
        "liberationsans",
        "segoeui",
    ]
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

pub struct FontCatalog {
    body_family: String,
    mono_family: String,
    db: Database,
    bundled_loaded_in_db: bool,
    system_loaded: bool,
    #[cfg(test)]
    system_scan_count: usize,
    system_paths: Option<Vec<(PathBuf, String)>>,
    loaded_files: HashSet<PathBuf>,
    faces: Vec<LoadedFont>,
    bundled_cache: HashMap<(&'static str, bool, bool), usize>,
    db_cache: HashMap<ID, usize>,
    face_coverage: HashMap<ID, PageCoverage>,
    style_cache: HashMap<FontStyle, usize>,
    glyph_cache: HashMap<(usize, char), bool>,
    fallback_cache: HashMap<(FontStyle, char), usize>,
    recent_fallbacks: HashMap<FontStyle, Vec<usize>>,
    svg_db: Option<Arc<Database>>,
}

impl FontCatalog {
    pub fn new(body_family: String, mono_family: String) -> Self {
        Self {
            body_family,
            mono_family,
            db: Database::new(),
            bundled_loaded_in_db: false,
            system_loaded: false,
            #[cfg(test)]
            system_scan_count: 0,
            system_paths: None,
            loaded_files: HashSet::new(),
            faces: Vec::new(),
            bundled_cache: HashMap::new(),
            db_cache: HashMap::new(),
            face_coverage: HashMap::new(),
            style_cache: HashMap::new(),
            glyph_cache: HashMap::new(),
            fallback_cache: HashMap::new(),
            recent_fallbacks: HashMap::new(),
            svg_db: None,
        }
    }

    pub fn body_family(&self) -> &str {
        &self.body_family
    }

    #[cfg(test)]
    pub fn system_fonts_loaded(&self) -> bool {
        self.system_loaded
    }

    #[cfg(test)]
    pub fn system_scan_count(&self) -> usize {
        self.system_scan_count
    }

    fn ensure_system_paths(&mut self) -> &[(PathBuf, String)] {
        self.system_paths
            .get_or_insert_with(collect_system_font_paths)
    }

    fn load_file_into_db(&mut self, path: &Path) {
        if self.loaded_files.insert(path.to_path_buf()) {
            let _ = self.db.load_font_file(path);
            self.svg_db = None;
        }
    }

    fn try_load_family_files(&mut self, family: &str) {
        if self.system_loaded {
            return;
        }
        let key = normalize_font_key(family);
        if key.len() < 3 {
            return;
        }
        // Match `<family>` exactly or `<family>-<variant>` / `<family><weight>`
        // (excluding unrelated script families like `notosansarabic` when
        // looking for `notosans`).
        let matches: Vec<PathBuf> = self
            .ensure_system_paths()
            .iter()
            .filter(|(_, stem)| {
                if let Some(rest) = stem.strip_prefix(&key) {
                    rest.is_empty()
                        || matches!(
                            rest,
                            "regular"
                                | "roman"
                                | "book"
                                | "bookitalic"
                                | "bookoblique"
                                | "bold"
                                | "italic"
                                | "it"
                                | "oblique"
                                | "bolditalic"
                                | "boldit"
                                | "boldoblique"
                                | "bdita"
                                | "medium"
                                | "mediumitalic"
                                | "mediumoblique"
                                | "semibold"
                                | "semibolditalic"
                                | "semiboldoblique"
                                | "demi"
                                | "demiitalic"
                                | "demioblique"
                                | "light"
                                | "lightitalic"
                                | "lightoblique"
                                | "extralight"
                                | "extrabold"
                                | "thin"
                                | "heavy"
                                | "heavyitalic"
                                | "black"
                                | "blackitalic"
                                | "bd"
                                | "bi"
                                | "i"
                                | "z"
                        )
                } else {
                    false
                }
            })
            .take(32)
            .map(|(p, _)| p.clone())
            .collect();
        for p in matches {
            self.load_file_into_db(&p);
        }
    }

    pub fn preload_styles(&mut self, styles: &[FontStyle]) {
        // Parse used bundled faces and warm their Latin OpenType ShapePlans in
        // parallel directly from static .rodata (zero font buffer allocation).
        let mut to_load: Vec<(&'static str, bool, bool, FontStyle)> = Vec::new();
        for &style in styles {
            if self.style_cache.contains_key(&style) {
                continue;
            }
            let requested = if style.mono {
                &self.mono_family
            } else {
                &self.body_family
            };
            if is_bundled_family(requested) {
                let canonical = if requested.eq_ignore_ascii_case(DEFAULT_MONO_FONT) {
                    DEFAULT_MONO_FONT
                } else {
                    DEFAULT_BODY_FONT
                };
                if !self
                    .bundled_cache
                    .contains_key(&(canonical, style.bold, style.italic))
                    && !to_load
                        .iter()
                        .any(|&(f, b, i, _)| f == canonical && b == style.bold && i == style.italic)
                {
                    to_load.push((canonical, style.bold, style.italic, style));
                }
            }
        }
        if to_load.len() <= 1 {
            if let Some((family, bold, italic, style)) = to_load.into_iter().next() {
                let idx = self.load_bundled(family, bold, italic);
                self.faces[idx].warm_latin_plan();
                self.style_cache.insert(style, idx);
            }
            return;
        }
        let loaded: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = to_load
                .into_iter()
                .map(|item @ (family, bold, italic, _)| {
                    scope.spawn(move || {
                        let face = find_bundled(family, bold, italic)
                            .or_else(|| find_bundled(family, false, false))
                            .expect("bundled font family exists");
                        let loaded =
                            LoadedFont::from_shared(face.shared(), 0).expect("bundled font parses");
                        loaded.warm_latin_plan();
                        (item, loaded)
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for ((family, bold, italic, style), font) in loaded {
            let idx = self.faces.len();
            self.faces.push(font);
            self.bundled_cache.insert((family, bold, italic), idx);
            self.style_cache.insert(style, idx);
        }
    }

    fn ensure_bundled_in_db(&mut self) {
        if self.bundled_loaded_in_db {
            return;
        }
        for face in &BUNDLED_FACES {
            self.db.load_font_source(Source::Binary(face.shared()));
        }
        self.db.set_serif_family(DEFAULT_BODY_FONT);
        self.db.set_sans_serif_family(DEFAULT_BODY_FONT);
        self.db.set_monospace_family(DEFAULT_MONO_FONT);
        self.bundled_loaded_in_db = true;
    }

    pub fn ensure_system_fonts(&mut self) {
        if self.system_loaded {
            return;
        }
        self.db.load_system_fonts();
        self.system_loaded = true;
        #[cfg(test)]
        {
            self.system_scan_count += 1;
        }
        self.svg_db = None;
    }

    fn load_bundled(&mut self, family: &'static str, bold: bool, italic: bool) -> usize {
        if let Some(&idx) = self.bundled_cache.get(&(family, bold, italic)) {
            return idx;
        }
        let face = find_bundled(family, bold, italic)
            .or_else(|| find_bundled(family, false, false))
            .expect("bundled font family exists");
        let data = face.shared();
        let loaded = LoadedFont::from_shared(data, 0).expect("bundled font parses");
        let idx = self.faces.len();
        self.faces.push(loaded);
        self.bundled_cache.insert((family, bold, italic), idx);
        idx
    }

    fn load_db_face(&mut self, id: ID) -> Option<usize> {
        if let Some(&idx) = self.db_cache.get(&id) {
            return Some(idx);
        }
        // SAFETY: system font files are immutable in practice; fontdb's memmap
        // fallback is the same mechanism used by GPUI/resvg/usvg/typst-kit.
        let (data, index) = unsafe { self.db.make_shared_face_data(id)? };
        let loaded = LoadedFont::from_shared(data, index)?;
        let idx = self.faces.len();
        self.faces.push(loaded);
        self.db_cache.insert(id, idx);
        Some(idx)
    }

    pub fn font(&self, id: usize) -> &LoadedFont {
        &self.faces[id]
    }

    fn has_glyph(&mut self, face_idx: usize, ch: char) -> bool {
        if let Some(&has) = self.glyph_cache.get(&(face_idx, ch)) {
            return has;
        }
        let has = self.faces[face_idx].has_glyph(ch);
        self.glyph_cache.insert((face_idx, ch), has);
        has
    }

    /// Resolves the primary font face index for `style`, loading system fonts
    /// only if the requested family is not one of the bundled families.
    pub fn primary_face(&mut self, style: FontStyle) -> usize {
        if let Some(&idx) = self.style_cache.get(&style) {
            return idx;
        }
        let requested = if style.mono {
            self.mono_family.clone()
        } else {
            self.body_family.clone()
        };
        let fallback_name = if style.mono {
            DEFAULT_MONO_FONT
        } else {
            DEFAULT_BODY_FONT
        };

        let idx = if is_bundled_family(&requested) {
            let canonical = if requested.eq_ignore_ascii_case(DEFAULT_MONO_FONT) {
                DEFAULT_MONO_FONT
            } else {
                DEFAULT_BODY_FONT
            };
            self.load_bundled(canonical, style.bold, style.italic)
        } else {
            self.try_load_family_files(&requested);
            let query = Query {
                families: &[Family::Name(&requested)],
                weight: if style.bold {
                    Weight::BOLD
                } else {
                    Weight::NORMAL
                },
                style: if style.italic {
                    Style::Italic
                } else {
                    Style::Normal
                },
                ..Default::default()
            };
            let found = self
                .db
                .query(&query)
                .filter(|&id| {
                    self.system_loaded
                        || self.db.face(id).is_some_and(|info| {
                            let is_italic = matches!(info.style, Style::Italic | Style::Oblique);
                            let is_bold = info.weight.0 >= 600;
                            is_italic == style.italic && is_bold == style.bold
                        })
                })
                .and_then(|id| self.load_db_face(id));
            match found {
                Some(idx) => idx,
                None => {
                    self.ensure_system_fonts();
                    self.db
                        .query(&query)
                        .and_then(|id| self.load_db_face(id))
                        .unwrap_or_else(|| {
                            self.load_bundled(fallback_name, style.bold, style.italic)
                        })
                }
            }
        };
        self.style_cache.insert(style, idx);
        idx
    }

    fn record_recent_fallback(&mut self, style: FontStyle, idx: usize) {
        let entry = self.recent_fallbacks.entry(style).or_default();
        if !entry.contains(&idx) {
            entry.push(idx);
        }
    }

    fn try_hinted_fallback(&mut self, style: FontStyle, ch: char) -> Option<usize> {
        let hints = fallback_stem_hints(ch);
        let want_italic = style.italic;
        let want_bold = style.bold;
        // Pick the single best-matching file per hint prefix so a family with
        // many weights (e.g. Thin/Light/Black) doesn't crowd out other hints.
        let mut best_per_hint: Vec<Option<(i32, PathBuf)>> = vec![None; hints.len()];
        for (path, stem) in self.ensure_system_paths() {
            for (h_idx, h) in hints.iter().enumerate() {
                let Some(rest) = stem.strip_prefix(h) else {
                    continue;
                };
                // Avoid matching e.g. `notosansarabic` for hint `notosans`.
                let variant_ok = rest.is_empty()
                    || rest.starts_with("regular")
                    || rest.starts_with("bold")
                    || rest.starts_with("italic")
                    || rest.starts_with("oblique")
                    || rest.starts_with("medium")
                    || rest.starts_with("book")
                    || rest.starts_with("jp")
                    || rest.starts_with("sc")
                    || rest.starts_with("tc")
                    || rest.starts_with("kr");
                if !variant_ok {
                    continue;
                }
                let mut score = 0i32;
                let has_italic = rest.contains("italic") || rest.contains("oblique");
                if has_italic == want_italic {
                    score += 8;
                }
                let has_bold = rest.contains("bold");
                if has_bold == want_bold {
                    score += 4;
                }
                if rest == "regular" || rest.is_empty() {
                    score += 2;
                }
                if best_per_hint[h_idx]
                    .as_ref()
                    .is_none_or(|(best_s, _)| score > *best_s)
                {
                    best_per_hint[h_idx] = Some((score, path.clone()));
                }
            }
        }

        let want_weight = if style.bold { 700 } else { 400 };
        for (_, path) in best_per_hint.into_iter().flatten() {
            self.load_file_into_db(&path);
            let mut ids: Vec<(i32, ID)> = self
                .db
                .faces()
                .filter(|f| match &f.source {
                    Source::File(p) | Source::SharedFile(p, _) => p == &path,
                    _ => false,
                })
                .map(|f| {
                    let mut s = 0i32;
                    if f.monospaced == style.mono {
                        s += 4;
                    }
                    let is_italic = matches!(f.style, Style::Italic | Style::Oblique);
                    if is_italic == want_italic {
                        s += 8;
                    }
                    s -= (i32::from(f.weight.0) - want_weight).abs() / 100;
                    (s, f.id)
                })
                .collect();
            ids.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
            for (_, id) in ids {
                let has = self
                    .db
                    .with_face_data(id, |bytes, index| {
                        ttf_parser::Face::parse(bytes, index)
                            .ok()
                            .and_then(|f| f.glyph_index(ch))
                            .is_some_and(|g| g.0 != 0)
                    })
                    .unwrap_or(false);
                if has && let Some(idx) = self.load_db_face(id) {
                    self.record_recent_fallback(style, idx);
                    return Some(idx);
                }
            }
        }
        None
    }

    /// Resolves the best font face for `(style, ch)`, keeping the primary face
    /// when it covers `ch` (or for whitespace/control chars), otherwise falling
    /// back to bundled faces and finally to installed system fonts.
    pub fn face_for_char(&mut self, style: FontStyle, ch: char) -> usize {
        let primary = self.primary_face(style);
        if ch.is_control() || ch.is_whitespace() || ch == '\u{200b}' || ch == '\u{feff}' {
            return primary;
        }
        if self.has_glyph(primary, ch) {
            return primary;
        }
        if let Some(&cached) = self.fallback_cache.get(&(style, ch)) {
            return cached;
        }

        // First check the same-class bundled fallback (e.g. if a user chose a
        // narrow system font, Libertinus Serif / DejaVu Sans Mono may cover it
        // without scanning all system fonts).
        let primary_bundled = if style.mono {
            DEFAULT_MONO_FONT
        } else {
            DEFAULT_BODY_FONT
        };
        let bundled_idx = self.load_bundled(primary_bundled, style.bold, style.italic);
        if bundled_idx != primary && self.has_glyph(bundled_idx, ch) {
            self.fallback_cache.insert((style, ch), bundled_idx);
            return bundled_idx;
        }

        // Check previously matched fallback fonts for this style before scanning system faces.
        if let Some(recent) = self.recent_fallbacks.get(&style) {
            for &idx in recent {
                if self.faces[idx].has_glyph(ch) {
                    self.glyph_cache.insert((idx, ch), true);
                    self.fallback_cache.insert((style, ch), idx);
                    return idx;
                }
                self.glyph_cache.insert((idx, ch), false);
            }
        }

        // Fast path: probe script-appropriate system font files before scanning
        // every installed font on the machine.
        if let Some(idx) = self.try_hinted_fallback(style, ch) {
            self.fallback_cache.insert((style, ch), idx);
            return idx;
        }

        // Load system fonts lazily and search for a matching face with this glyph.
        self.ensure_system_fonts();
        let want_weight = if style.bold { 700 } else { 400 };
        let want_italic = style.italic;
        // Nastaliq stacks letters on multiple baselines. PDF readers can
        // split a word into separate lines when copying it. Prefer a body
        // face for Arabic fallback, preserving explicitly selected families.
        let arabic = unicode_bidi::bidi_class(ch) == unicode_bidi::BidiClass::AL;
        let cjk = is_cjk_char(ch);
        let mut candidates: Vec<(i32, ID)> = self
            .db
            .faces()
            .filter(|info| {
                self.face_coverage
                    .get(&info.id)
                    .is_none_or(|cov| cov.might_have(ch))
            })
            .map(|info| {
                let mut score = 0i32;
                if arabic
                    && info
                        .families
                        .iter()
                        .any(|(name, _)| name == "Noto Sans Arabic")
                {
                    score += 8;
                }
                if cjk
                    && info.families.iter().any(|(name, _)| {
                        name.contains("CJK")
                            || name.contains("Han")
                            || name.contains("Gothic")
                            || name.contains("Mincho")
                    })
                {
                    score += 8;
                }
                if info.monospaced == style.mono {
                    score += 4;
                }
                let is_italic = matches!(info.style, Style::Italic | Style::Oblique);
                if is_italic == want_italic {
                    score += 2;
                }
                let weight_diff = (i32::from(info.weight.0) - want_weight).abs();
                score -= weight_diff / 100;
                (score, info.id)
            })
            .collect();
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

        let mut found = primary;
        if candidates.len() > 32 {
            // Probe candidate faces in parallel across cores so missing glyphs
            // (e.g. CJK without a CJK font installed) scan all system faces once
            // without stalling a single core.
            let db = &self.db;
            let threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(candidates.len())
                .min(12);
            let chunk_size = candidates.len().div_ceil(threads);
            let probed: Vec<_> = std::thread::scope(|scope| {
                let handles: Vec<_> = candidates
                    .chunks(chunk_size)
                    .map(|chunk| {
                        scope.spawn(move || {
                            let mut hit = None;
                            let mut misses = Vec::new();
                            for &(_, id) in chunk {
                                let res = db
                                    .with_face_data(id, |bytes, index| {
                                        let Ok(f) = ttf_parser::Face::parse(bytes, index) else {
                                            return (false, None);
                                        };
                                        let has = f.glyph_index(ch).is_some_and(|g| g.0 != 0);
                                        let cov = (!has).then(|| PageCoverage::from_face(&f));
                                        (has, cov)
                                    })
                                    .unwrap_or((false, None));
                                if res.0 {
                                    hit = Some(id);
                                    break;
                                }
                                if let Some(cov) = res.1 {
                                    misses.push((id, cov));
                                }
                            }
                            (hit, misses)
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let mut winner = None;
            for (hit, misses) in probed {
                for (id, cov) in misses {
                    self.face_coverage.insert(id, cov);
                }
                if winner.is_none() && hit.is_some() {
                    winner = hit;
                }
            }
            if let Some(id) = winner
                && let Some(idx) = self.load_db_face(id)
            {
                found = idx;
                self.record_recent_fallback(style, idx);
            }
        } else {
            for (_, id) in candidates {
                let (has, cov) = self
                    .db
                    .with_face_data(id, |bytes, index| {
                        let Ok(f) = ttf_parser::Face::parse(bytes, index) else {
                            return (false, None);
                        };
                        let has = f.glyph_index(ch).is_some_and(|g| g.0 != 0);
                        let cov = (!has).then(|| PageCoverage::from_face(&f));
                        (has, cov)
                    })
                    .unwrap_or((false, None));
                if let Some(cov) = cov {
                    self.face_coverage.insert(id, cov);
                }
                if has && let Some(idx) = self.load_db_face(id) {
                    found = idx;
                    self.record_recent_fallback(style, idx);
                    break;
                }
            }
        }
        if found == primary {
            let other_bundled = if style.mono {
                DEFAULT_BODY_FONT
            } else {
                DEFAULT_MONO_FONT
            };
            let idx = self.load_bundled(other_bundled, style.bold, style.italic);
            if self.has_glyph(idx, ch) {
                found = idx;
            }
        }
        self.fallback_cache.insert((style, ch), found);
        found
    }

    pub fn has_family(&mut self, family: &str) -> bool {
        if is_bundled_family(family) {
            return true;
        }
        self.try_load_family_files(family);
        if self
            .db
            .query(&Query {
                families: &[Family::Name(family)],
                ..Default::default()
            })
            .is_some()
        {
            return true;
        }
        self.ensure_system_fonts();
        self.db
            .query(&Query {
                families: &[Family::Name(family)],
                ..Default::default()
            })
            .is_some()
    }

    /// Returns a `fontdb::Database` for `usvg` / `krilla-svg` SVG text rendering.
    /// When `full_bundled` is false (Mermaid diagrams), only loads the bundled
    /// body regular/bold faces needed for diagram labels instead of decompressing
    /// all 8 bundled fonts.
    pub fn svg_fontdb_for_mermaid(&mut self) -> Arc<Database> {
        if self.system_loaded {
            return self.svg_fontdb();
        }
        if let Some(ref db) = self.svg_db {
            return db.clone();
        }
        let body = self.body_family.clone();
        let has_body = self.has_family(&body);
        let mut db = self.db.clone();
        let canonical = if has_body && is_bundled_family(&body) {
            if body.eq_ignore_ascii_case(DEFAULT_MONO_FONT) {
                Some(DEFAULT_MONO_FONT)
            } else {
                Some(DEFAULT_BODY_FONT)
            }
        } else if !has_body {
            Some(DEFAULT_BODY_FONT)
        } else {
            None
        };
        if let Some(fam) = canonical {
            for (b, i) in [(false, false), (true, false), (false, true)] {
                if let Some(face) = find_bundled(fam, b, i) {
                    db.load_font_source(Source::Binary(face.shared()));
                }
            }
            db.set_serif_family(fam);
            db.set_sans_serif_family(fam);
        } else {
            db.set_serif_family(&body);
            db.set_sans_serif_family(&body);
        }
        let arc = Arc::new(db);
        self.svg_db = Some(arc.clone());
        arc
    }

    /// Returns a `fontdb::Database` for `usvg` / `krilla-svg` SVG text rendering.
    pub fn svg_fontdb(&mut self) -> Arc<Database> {
        if let Some(ref db) = self.svg_db {
            return db.clone();
        }
        let body = self.body_family.clone();
        let mono = self.mono_family.clone();
        let has_body = self.has_family(&body);
        let has_mono = self.has_family(&mono);
        self.ensure_bundled_in_db();
        let mut db = self.db.clone();
        if has_body {
            db.set_serif_family(&body);
            db.set_sans_serif_family(&body);
        }
        if has_mono {
            db.set_monospace_family(&mono);
        }
        let arc = Arc::new(db);
        self.svg_db = Some(arc.clone());
        arc
    }

    /// Returns `true` if any Mermaid source contains a visible character missing
    /// from the primary regular or bold body font, requiring system fonts for
    /// SVG text shaping and label measurement.
    pub fn mermaid_needs_system_fonts<'a>(
        &mut self,
        sources: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        let regular_id = self.primary_face(FontStyle {
            mono: false,
            bold: false,
            italic: false,
        });
        let bold_id = self.primary_face(FontStyle {
            mono: false,
            bold: true,
            italic: false,
        });
        let mut checked = HashSet::new();
        for src in sources {
            if src.is_ascii() {
                continue;
            }
            for ch in src.chars() {
                if ch.is_ascii()
                    || ch.is_control()
                    || ch.is_whitespace()
                    || ch == '\u{200b}'
                    || ch == '\u{feff}'
                    || !checked.insert(ch)
                {
                    continue;
                }
                if !self.has_glyph(regular_id, ch) || !self.has_glyph(bold_id, ch) {
                    return true;
                }
            }
        }
        false
    }

    pub fn diagram_font<'a>(&mut self, sources: impl IntoIterator<Item = &'a str>) -> DiagramFont {
        let requested = self.body_family.clone();
        let family = if self.has_family(&requested) {
            requested
        } else {
            DEFAULT_BODY_FONT.to_owned()
        };
        let regular_style = FontStyle {
            mono: false,
            bold: false,
            italic: false,
        };
        let bold_style = FontStyle {
            mono: false,
            bold: true,
            italic: false,
        };
        let regular_id = self.primary_face(regular_style);
        let bold_id = self.primary_face(bold_style);
        let mut regular_fallbacks: Vec<LoadedFont> = Vec::new();
        let mut bold_fallbacks: Vec<LoadedFont> = Vec::new();
        let mut seen_reg = HashSet::from([regular_id]);
        let mut seen_bold = HashSet::from([bold_id]);
        let mut checked = HashSet::new();
        for src in sources {
            if src.is_ascii() {
                continue;
            }
            for ch in src.chars() {
                if ch.is_ascii()
                    || ch.is_control()
                    || ch.is_whitespace()
                    || ch == '\u{200b}'
                    || ch == '\u{feff}'
                    || !checked.insert(ch)
                {
                    continue;
                }
                if !self.has_glyph(regular_id, ch) {
                    let fb = self.face_for_char(regular_style, ch);
                    if seen_reg.insert(fb) {
                        regular_fallbacks.push(self.faces[fb].clone());
                    }
                }
                if !self.has_glyph(bold_id, ch) {
                    let fb = self.face_for_char(bold_style, ch);
                    if seen_bold.insert(fb) {
                        bold_fallbacks.push(self.faces[fb].clone());
                    }
                }
            }
        }
        let regular = self.faces[regular_id].clone();
        let bold = self.faces[bold_id].clone();
        let width_px: mdeditor_graphics::TextWidthFn = Arc::new(move |text, is_bold, font_size| {
            let face = if is_bold { &bold } else { &regular };
            let fallbacks = if is_bold {
                &bold_fallbacks
            } else {
                &regular_fallbacks
            };
            if text.is_ascii() || fallbacks.is_empty() {
                return f64::from(face.measure_em(text)) * font_size;
            }
            let mut em = 0.0f32;
            let mut buf = [0u8; 4];
            for ch in text.chars() {
                if ch == '\u{00ad}' {
                    continue;
                }
                let s = ch.encode_utf8(&mut buf);
                if ch.is_ascii() || ch.is_whitespace() || face.has_glyph(ch) {
                    em += face.measure_em(s);
                } else if let Some(fb) = fallbacks.iter().find(|f| f.has_glyph(ch)) {
                    em += fb.measure_em(s);
                } else if is_cjk_char(ch) || matches!(ch as u32, 0x1F000..=0x1FFFF) {
                    em += 1.0;
                } else if !ch.is_control() {
                    em += 0.6;
                }
            }
            f64::from(em) * font_size
        });
        let background = "#ffffde";
        let config = serde_json::json!({
            "theme": "default",
            "fontFamily": family,
            "themeVariables": {
                "fontFamily": family,
                "clusterBkg": background,
                "actorLineColor": "#bdc6d1"
            }
        });
        let renderer = mdeditor_graphics::MermaidRenderer::new(config, width_px, background)
            .ok()
            .map(Arc::new);
        DiagramFont { renderer }
    }
}

/// Mermaid label measurement context bound to the print body font.
#[derive(Clone)]
pub struct DiagramFont {
    renderer: Option<Arc<mdeditor_graphics::MermaidRenderer>>,
}

impl DiagramFont {
    pub fn render(&self, source: &str) -> Result<String, String> {
        let Some(ref renderer) = self.renderer else {
            return Err("Mermaid renderer initialization failed".into());
        };
        renderer.render(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_fast_path_and_system_fallback() {
        assert!(embedded_covers(
            DEFAULT_BODY_FONT,
            DEFAULT_MONO_FONT,
            "# Guía de imágenes — café"
        ));
        assert!(!embedded_covers("DejaVu Sans", DEFAULT_MONO_FONT, "hello"));
        assert!(!embedded_covers(
            DEFAULT_BODY_FONT,
            DEFAULT_MONO_FONT,
            "日本語"
        ));
    }

    #[test]
    fn bundled_faces_load_all_styles_without_system_scan() {
        let mut catalog = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        for mono in [false, true] {
            for bold in [false, true] {
                for italic in [false, true] {
                    let style = FontStyle { mono, bold, italic };
                    let id = catalog.face_for_char(style, 'A');
                    let (glyphs, adv) = catalog.font(id).shape("Hello", false);
                    assert!(!glyphs.is_empty());
                    assert!(adv > 0.0);
                }
            }
        }
        assert!(!catalog.system_fonts_loaded());
    }

    #[test]
    fn cached_shape_plans_and_preload_styles_stay_consistent() {
        let mut catalog = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let styles = [
            FontStyle {
                mono: false,
                bold: false,
                italic: false,
            },
            FontStyle {
                mono: false,
                bold: true,
                italic: false,
            },
            FontStyle {
                mono: true,
                bold: false,
                italic: false,
            },
        ];
        catalog.preload_styles(&styles);
        assert!(!catalog.system_fonts_loaded());

        let body_id = catalog.primary_face(styles[0]);
        let font = catalog.font(body_id);
        let (g1, a1) = font.shape("Office 12345", false);
        let (g2, a2) = font.shape("Office 12345", false);
        assert_eq!(g1.len(), g2.len());
        assert!((a1 - a2).abs() < 1e-6);
        let (g_num, a_num) = font.shape("12345", false);
        assert_eq!(g_num.len(), 5);
        assert!(a_num > 0.0);

        let cov = PageCoverage::from_face(font.rb_face());
        assert!(cov.might_have('A'));
        assert!(!cov.might_have('日'));
    }

    #[test]
    fn fallback_cache_preserves_distinct_styles() {
        let regular = FontStyle {
            mono: false,
            bold: false,
            italic: false,
        };
        let bold = FontStyle {
            mono: false,
            bold: true,
            italic: false,
        };
        // Check whether separate regular and bold Arabic faces exist on this host.
        let mut probe_reg = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let reg_only = probe_reg.face_for_char(regular, 'م');
        let reg_is_bold = probe_reg.font(reg_only).rb_face().is_bold();

        let mut probe_bold = FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let bold_only = probe_bold.face_for_char(bold, 'م');
        let bold_is_bold = probe_bold.font(bold_only).rb_face().is_bold();

        // Always verify style-keyed cache isolation directly.
        let mut cat_bold_first =
            FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let b1 = cat_bold_first.face_for_char(bold, 'م');
        let r1 = cat_bold_first.face_for_char(regular, 'م');

        let mut cat_reg_first =
            FontCatalog::new(DEFAULT_BODY_FONT.into(), DEFAULT_MONO_FONT.into());
        let r2 = cat_reg_first.face_for_char(regular, 'م');
        let b2 = cat_reg_first.face_for_char(bold, 'م');

        assert_eq!(cat_bold_first.font(b1).rb_face().is_bold(), bold_is_bold);
        assert_eq!(cat_bold_first.font(r1).rb_face().is_bold(), reg_is_bold);
        assert_eq!(cat_reg_first.font(r2).rb_face().is_bold(), reg_is_bold);
        assert_eq!(cat_reg_first.font(b2).rb_face().is_bold(), bold_is_bold);
        if reg_is_bold != bold_is_bold {
            assert_ne!(b1, r1);
            assert_ne!(b2, r2);
        }
    }

    #[test]
    fn primary_face_loads_full_system_db_when_fast_path_misses_requested_style() {
        let mut full_db = Database::new();
        full_db.load_system_fonts();
        // Verify families with non-standard variant filenames (such as C059-Roman /
        // C059-BdIta or URWBookman-LightItalic / URWBookman-Demi) resolve distinct
        // regular, bold, italic, and bold-italic faces when installed.
        for family in ["C059", "URW Bookman"] {
            let mut expected = HashSet::new();
            for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
                if let Some(id) = full_db.query(&Query {
                    families: &[Family::Name(family)],
                    weight: if bold { Weight::BOLD } else { Weight::NORMAL },
                    style: if italic { Style::Italic } else { Style::Normal },
                    ..Default::default()
                }) {
                    expected.insert(id);
                }
            }
            if expected.len() >= 2 {
                let mut cat = FontCatalog::new(family.into(), DEFAULT_MONO_FONT.into());
                let mut got = HashSet::new();
                for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
                    got.insert(cat.primary_face(FontStyle {
                        mono: false,
                        bold,
                        italic,
                    }));
                }
                assert_eq!(
                    got.len(),
                    expected.len(),
                    "{family}: resolved {} faces instead of {}",
                    got.len(),
                    expected.len()
                );
            }
        }
        // Also verify that if a partially-loaded DB only holds a non-matching weight
        // for a family, primary_face falls back to a full system scan instead of
        // accepting the wrong weight.
        let mut cat = FontCatalog::new("Noto Sans".into(), DEFAULT_MONO_FONT.into());
        if let Some(bold_id) = full_db.query(&Query {
            families: &[Family::Name("Noto Sans")],
            weight: Weight::BOLD,
            style: Style::Normal,
            ..Default::default()
        }) && let Some(face) = full_db.face(bold_id)
            && face.weight.0 >= 600
        {
            // Seed only the bold face without loading regular, blocking path lookup.
            cat.system_paths = Some(Vec::new());
            if let Source::File(ref path) | Source::SharedFile(ref path, _) = face.source {
                let _ = cat.db.load_font_file(path);
                let reg_idx = cat.primary_face(FontStyle {
                    mono: false,
                    bold: false,
                    italic: false,
                });
                assert!(cat.system_fonts_loaded());
                assert!(!cat.font(reg_idx).rb_face().is_bold());
            }
        }
    }
}
