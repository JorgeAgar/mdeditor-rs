//! Typst only sees generated markup and explicitly registered images.
//! It cannot load arbitrary source files, packages or URLs.
use std::collections::HashMap;
use typst::{
    Library, LibraryExt, World,
    diag::{FileError, FileResult, SourceDiagnostic},
    foundations::{Bytes, Datetime},
    layout::PagedDocument,
    syntax::{FileId, Source},
    text::{Font, FontBook},
    utils::LazyHash,
};
use typst_kit::fonts::{FontSlot, Fonts};

struct PrintWorld {
    source: Source,
    images: HashMap<FileId, Bytes>,
    book: LazyHash<FontBook>,
    slots: Vec<FontSlot>,
    library: LazyHash<Library>,
}

impl World for PrintWorld {
    fn main(&self) -> FileId {
        self.source.id()
    }
    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main() {
            Ok(self.source.clone())
        } else {
            Err(FileError::AccessDenied)
        }
    }
    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.images.get(&id).cloned().ok_or(FileError::AccessDenied)
    }
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }
    fn book(&self) -> &LazyHash<FontBook> {
        &self.book
    }
    fn font(&self, index: usize) -> Option<Font> {
        self.slots.get(index)?.get()
    }
    fn today(&self, _: Option<i64>) -> Option<Datetime> {
        None
    }
}

fn embedded_covers(fonts: &Fonts, font: &str, mono: &str, source: &str) -> bool {
    let body_key = font.to_lowercase();
    let mono_key = mono.to_lowercase();
    if !fonts.book.contains_family(&body_key) || !fonts.book.contains_family(&mono_key) {
        return false;
    }
    let load = |family: &str| {
        fonts
            .book
            .select(family, Default::default())
            .and_then(|id| fonts.fonts.get(id)?.get())
    };
    let (Some(body_face), Some(mono_face)) = (load(&body_key), load(&mono_key)) else {
        return false;
    };
    // Printable ASCII is covered by the bundled body and monospace fonts; only
    // check distinct non-ASCII characters (skipping soft-wrap zero-width spaces).
    let mut checked = std::collections::HashSet::new();
    for ch in source.chars() {
        if ch.is_ascii() || ch.is_control() || ch == '\u{200b}' || !checked.insert(ch) {
            continue;
        }
        if body_face.ttf().glyph_index(ch).is_none() || mono_face.ttf().glyph_index(ch).is_none() {
            return false;
        }
    }
    true
}

fn resolve_fonts(page: &mut crate::layout::Page) -> Fonts {
    let cached = page.fonts.take();
    if let Some(set) = cached {
        if set.includes_system || embedded_covers(&set.fonts, &page.font, &page.mono, &page.source)
        {
            return set.fonts;
        }
        return Fonts::searcher().search();
    }
    let embedded = Fonts::searcher().include_system_fonts(false).search();
    if embedded_covers(&embedded, &page.font, &page.mono, &page.source) {
        return embedded;
    }
    Fonts::searcher().search()
}

pub fn compile(mut page: crate::layout::Page) -> Result<Vec<u8>, String> {
    let Fonts { book, fonts } = resolve_fonts(&mut page);
    let world = PrintWorld {
        source: Source::detached(page.source),
        images: page.images,
        book: LazyHash::new(book),
        slots: fonts,
        library: LazyHash::new(Library::default()),
    };
    let diagnostics = |errors: typst::ecow::EcoVec<SourceDiagnostic>| {
        errors
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let doc = typst::compile::<PagedDocument>(&world)
        .output
        .map_err(diagnostics)?;
    typst_pdf::pdf(&doc, &Default::default()).map_err(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_fast_path_and_system_fallback() {
        let embedded = Fonts::searcher().include_system_fonts(false).search();
        assert!(embedded_covers(
            &embedded,
            "Libertinus Serif",
            "DejaVu Sans Mono",
            "# Guía de imágenes — café"
        ));
        // Non-embedded family triggers system font search.
        assert!(!embedded_covers(
            &embedded,
            "DejaVu Sans",
            "DejaVu Sans Mono",
            "hello"
        ));
        // Uncovered CJK / emoji triggers system font search.
        assert!(!embedded_covers(
            &embedded,
            "Libertinus Serif",
            "DejaVu Sans Mono",
            "日本語"
        ));
    }
}
