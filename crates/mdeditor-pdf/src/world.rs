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

pub fn compile(page: crate::layout::Page) -> Result<Vec<u8>, String> {
    let Fonts { book, fonts } = page
        .fonts
        .into_inner()
        .unwrap_or_else(|| Fonts::searcher().search());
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
