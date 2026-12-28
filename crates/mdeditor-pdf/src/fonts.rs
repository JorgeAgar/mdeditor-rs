//! Bundled font decompression, on-demand system font discovery, glyph lookup,
//! text shaping and Mermaid font measurement.
use flate2::read::ZlibDecoder;
use fontdb::{Database, Family, ID, Query, Source, Style, Weight};
use krilla::text::{Font as KrillaFont, GlyphId, KrillaGlyph};
use rustybuzz::{Direction, UnicodeBuffer};
use std::{
    collections::HashMap,
    io::Read,
    sync::{Arc, OnceLock},
};

pub const DEFAULT_BODY_FONT: &str = "Libertinus Serif";
pub const DEFAULT_MONO_FONT: &str = "DejaVu Sans Mono";

struct BundledFace {
    family: &'static str,
    bold: bool,
    italic: bool,
    compressed: &'static [u8],
    decoded: OnceLock<Arc<Vec<u8>>>,
}

impl BundledFace {
    const fn new(
        family: &'static str,
        bold: bool,
        italic: bool,
        compressed: &'static [u8],
    ) -> Self {
        Self {
            family,
            bold,
            italic,
            compressed,
            decoded: OnceLock::new(),
        }
    }

    fn bytes(&self) -> Arc<Vec<u8>> {
        self.decoded
            .get_or_init(|| {
                let mut decoder = ZlibDecoder::new(self.compressed);
                let mut out = Vec::with_capacity(self.compressed.len() * 2);
                decoder
                    .read_to_end(&mut out)
                    .expect("bundled zlib font data is valid");
                Arc::new(out)
            })
            .clone()
    }
}

static BUNDLED_FACES: [BundledFace; 8] = [
    BundledFace::new(
        DEFAULT_BODY_FONT,
        false,
        false,
        include_bytes!("../assets/fonts/LibertinusSerif-Regular.otf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_BODY_FONT,
        true,
        false,
        include_bytes!("../assets/fonts/LibertinusSerif-Bold.otf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_BODY_FONT,
        false,
        true,
        include_bytes!("../assets/fonts/LibertinusSerif-Italic.otf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_BODY_FONT,
        true,
        true,
        include_bytes!("../assets/fonts/LibertinusSerif-BoldItalic.otf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        false,
        false,
        include_bytes!("../assets/fonts/DejaVuSansMono.ttf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        true,
        false,
        include_bytes!("../assets/fonts/DejaVuSansMono-Bold.ttf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        false,
        true,
        include_bytes!("../assets/fonts/DejaVuSansMono-Oblique.ttf.zlib"),
    ),
    BundledFace::new(
        DEFAULT_MONO_FONT,
        true,
        true,
        include_bytes!("../assets/fonts/DejaVuSansMono-BoldOblique.ttf.zlib"),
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

#[derive(Clone)]
pub struct LoadedFont {
    pub data: Arc<dyn AsRef<[u8]> + Send + Sync>,
    pub index: u32,
    pub krilla: KrillaFont,
    pub ascent_em: f32,
    pub descent_em: f32,
    pub units_per_em: f32,
    pub strikeout_pos_em: f32,
    pub strikeout_size_em: f32,
    ascii_advance_em: [f32; 128],
    ascii_has_glyph: [bool; 128],
}

impl LoadedFont {
    fn from_shared(data: Arc<dyn AsRef<[u8]> + Send + Sync>, index: u32) -> Option<Self> {
        let face = ttf_parser::Face::parse(data.as_ref().as_ref(), index).ok()?;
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
        let krilla = KrillaFont::new(data.clone().into(), index)?;
        Some(Self {
            data,
            index,
            krilla,
            ascent_em,
            descent_em,
            units_per_em: upem,
            strikeout_pos_em,
            strikeout_size_em,
            ascii_advance_em,
            ascii_has_glyph,
        })
    }

    pub fn has_glyph(&self, ch: char) -> bool {
        if (ch as u32) < 128 {
            return self.ascii_has_glyph[ch as usize];
        }
        ttf_parser::Face::parse(self.data.as_ref().as_ref(), self.index)
            .ok()
            .and_then(|f| f.glyph_index(ch))
            .is_some_and(|gid| gid.0 != 0)
    }

    /// Fast horizontal advance estimate in ems for line-breaking measurement.
    pub fn measure_em(&self, text: &str) -> f32 {
        if text.is_ascii() {
            return text
                .bytes()
                .map(|b| self.ascii_advance_em[b as usize])
                .sum();
        }
        let Ok(face) = ttf_parser::Face::parse(self.data.as_ref().as_ref(), self.index) else {
            return 0.0;
        };
        let mut adv = 0.0f32;
        for ch in text.chars() {
            if (ch as u32) < 128 {
                adv += self.ascii_advance_em[ch as usize];
            } else if let Some(gid) = face.glyph_index(ch)
                && let Some(h) = face.glyph_hor_advance(gid)
            {
                adv += f32::from(h) / self.units_per_em;
            }
        }
        adv
    }

    pub fn shape(&self, text: &str, rtl: bool) -> (Vec<KrillaGlyph>, f32) {
        if text.is_empty() {
            return (Vec::new(), 0.0);
        }
        let Some(rb_face) = rustybuzz::Face::from_slice(self.data.as_ref().as_ref(), self.index)
        else {
            return (Vec::new(), 0.0);
        };
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        buffer.set_direction(if rtl {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        });
        let output = rustybuzz::shape(&rb_face, &[], buffer);
        let positions = output.glyph_positions();
        let infos = output.glyph_infos();
        let upem = self.units_per_em;
        let mut glyphs = Vec::with_capacity(output.len());
        let mut advance_em = 0.0f32;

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
    let Some(body_raw) = find_bundled(font, false, false).map(BundledFace::bytes) else {
        return false;
    };
    let Some(mono_raw) = find_bundled(mono, false, false).map(BundledFace::bytes) else {
        return false;
    };
    let (Ok(body_face), Ok(mono_face)) = (
        ttf_parser::Face::parse(&body_raw, 0),
        ttf_parser::Face::parse(&mono_raw, 0),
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

pub struct FontCatalog {
    body_family: String,
    mono_family: String,
    db: Database,
    bundled_loaded_in_db: bool,
    system_loaded: bool,
    #[cfg(test)]
    system_scan_count: usize,
    faces: Vec<LoadedFont>,
    bundled_cache: HashMap<(&'static str, bool, bool), usize>,
    db_cache: HashMap<ID, usize>,
    style_cache: HashMap<FontStyle, usize>,
    glyph_cache: HashMap<(usize, char), bool>,
    fallback_cache: HashMap<(FontStyle, char), usize>,
    recent_fallbacks: Vec<usize>,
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
            faces: Vec::new(),
            bundled_cache: HashMap::new(),
            db_cache: HashMap::new(),
            style_cache: HashMap::new(),
            glyph_cache: HashMap::new(),
            fallback_cache: HashMap::new(),
            recent_fallbacks: Vec::new(),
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

    fn ensure_bundled_in_db(&mut self) {
        if self.bundled_loaded_in_db {
            return;
        }
        for face in &BUNDLED_FACES {
            self.db.load_font_source(Source::Binary(face.bytes()));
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
        self.ensure_bundled_in_db();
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
        let data: Arc<dyn AsRef<[u8]> + Send + Sync> = face.bytes();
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
            self.ensure_system_fonts();
            let query = Query {
                families: &[Family::Name(&requested), Family::Name(fallback_name)],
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
            self.db
                .query(&query)
                .and_then(|id| self.load_db_face(id))
                .unwrap_or_else(|| self.load_bundled(fallback_name, style.bold, style.italic))
        };
        self.style_cache.insert(style, idx);
        idx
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

        // Check previously matched fallback fonts before scanning all system faces.
        for i in 0..self.recent_fallbacks.len() {
            let idx = self.recent_fallbacks[i];
            if self.has_glyph(idx, ch) {
                self.fallback_cache.insert((style, ch), idx);
                return idx;
            }
        }

        // Load system fonts lazily and search for a matching face with this glyph.
        self.ensure_system_fonts();
        let want_weight = if style.bold { 700 } else { 400 };
        let want_italic = style.italic;
        // Nastaliq stacks letters on multiple baselines. PDF readers can
        // split a word into separate lines when copying it. Prefer a body
        // face for Arabic fallback, preserving explicitly selected families.
        let arabic = unicode_bidi::bidi_class(ch) == unicode_bidi::BidiClass::AL;
        let mut candidates: Vec<(i32, ID)> = self
            .db
            .faces()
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
        for (_, id) in candidates {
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
                found = idx;
                if !self.recent_fallbacks.contains(&idx) {
                    self.recent_fallbacks.push(idx);
                }
                break;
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
        self.ensure_system_fonts();
        self.db
            .query(&Query {
                families: &[Family::Name(family)],
                ..Default::default()
            })
            .is_some()
    }

    /// Returns a `fontdb::Database` for `usvg` / `krilla-svg` SVG text rendering.
    pub fn svg_fontdb(&mut self) -> Arc<Database> {
        if let Some(ref db) = self.svg_db {
            return db.clone();
        }
        let has_body = self.has_family(&self.body_family.clone());
        let has_mono = self.has_family(&self.mono_family.clone());
        self.ensure_bundled_in_db();
        let mut db = self.db.clone();
        if has_body {
            db.set_serif_family(&self.body_family);
            db.set_sans_serif_family(&self.body_family);
        }
        if has_mono {
            db.set_monospace_family(&self.mono_family);
        }
        let arc = Arc::new(db);
        self.svg_db = Some(arc.clone());
        arc
    }

    pub fn diagram_font(&mut self) -> DiagramFont {
        let requested = self.body_family.clone();
        let family = if self.has_family(&requested) {
            requested
        } else {
            DEFAULT_BODY_FONT.to_owned()
        };
        let mut faces = Vec::new();
        for bold in [false, true] {
            let bytes = if is_bundled_family(&family) {
                let canonical = if family.eq_ignore_ascii_case(DEFAULT_MONO_FONT) {
                    DEFAULT_MONO_FONT
                } else {
                    DEFAULT_BODY_FONT
                };
                find_bundled(canonical, bold, false).map(|f| f.bytes().as_ref().clone())
            } else {
                self.ensure_system_fonts();
                let query = Query {
                    families: &[Family::Name(&family)],
                    weight: if bold { Weight::BOLD } else { Weight::NORMAL },
                    ..Default::default()
                };
                self.db
                    .query(&query)
                    .and_then(|id| self.db.with_face_data(id, |b, _| b.to_vec()))
            };
            if let Some(b) = bytes {
                faces.push(b);
            }
        }
        let measure = mdeditor_graphics::native_font_context(faces);
        DiagramFont { family, measure }
    }
}

/// Mermaid label measurement context bound to the print body font.
pub struct DiagramFont {
    family: String,
    measure: Option<mdeditor_graphics::NativeFontContext>,
}

impl DiagramFont {
    pub fn render(&self, source: &str) -> Result<String, String> {
        let background = "#ffffde";
        let config = serde_json::json!({
            "theme": "default",
            "fontFamily": self.family,
            "themeVariables": {
                "fontFamily": self.family,
                "clusterBkg": background,
                "actorLineColor": "#bdc6d1"
            }
        });
        mdeditor_graphics::mermaid_svg_with_titles(
            source,
            config,
            self.measure.as_ref(),
            background,
        )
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
}
