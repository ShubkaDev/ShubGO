//! UniFFI bridge for the in-app universal viewer (`shubgo_viewer`).

use std::path::Path;

use crate::CoreError;

/// High-level kind of a file, selecting the viewer in Compose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ViewerKind {
    Image,
    Video,
    Audio,
    Pdf,
    Document,
    Spreadsheet,
    Presentation,
    Archive,
    Code,
    Text,
    Markdown,
    Html,
    Other,
}

impl From<shubgo_viewer::FileKind> for ViewerKind {
    fn from(kind: shubgo_viewer::FileKind) -> Self {
        use shubgo_viewer::FileKind as K;
        match kind {
            K::Image => ViewerKind::Image,
            K::Video => ViewerKind::Video,
            K::Audio => ViewerKind::Audio,
            K::Pdf => ViewerKind::Pdf,
            K::Document => ViewerKind::Document,
            K::Spreadsheet => ViewerKind::Spreadsheet,
            K::Presentation => ViewerKind::Presentation,
            K::Archive => ViewerKind::Archive,
            K::Code => ViewerKind::Code,
            K::Text => ViewerKind::Text,
            K::Markdown => ViewerKind::Markdown,
            K::Html => ViewerKind::Html,
            K::Other => ViewerKind::Other,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerTextWindow {
    pub text: String,
    pub next_offset: u64,
    pub total_size: u64,
    pub eof: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerSyntaxSpan {
    pub start: u32,
    pub end: u32,
    pub color: u32,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub truncated: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerArchiveEntry {
    pub index: u32,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

fn io_err(err: anyhow::Error) -> CoreError {
    CoreError::Io {
        detail: format!("{err:#}"),
    }
}

pub(crate) fn kind(path: &str) -> ViewerKind {
    shubgo_viewer::detect_kind(path).into()
}

pub(crate) fn read_text(
    path: &str,
    offset: u64,
    max_bytes: u32,
) -> Result<ViewerTextWindow, CoreError> {
    let window = shubgo_viewer::read_text_window(Path::new(path), offset, max_bytes as usize)
        .map_err(io_err)?;
    Ok(ViewerTextWindow {
        text: window.text,
        next_offset: window.next_offset,
        total_size: window.total_size,
        eof: window.eof,
    })
}

pub(crate) fn read_all_text(path: &str, max_bytes: u32) -> Result<String, CoreError> {
    shubgo_viewer::read_all_text(Path::new(path), max_bytes as usize).map_err(io_err)
}

pub(crate) fn highlight(path: &str, text: &str) -> Vec<ViewerSyntaxSpan> {
    shubgo_viewer::highlight_spans(path, text)
        .into_iter()
        .map(|s| ViewerSyntaxSpan {
            start: s.start,
            end: s.end,
            color: s.color,
            bold: s.bold,
            italic: s.italic,
        })
        .collect()
}

pub(crate) fn markdown_html(path: &str) -> Result<String, CoreError> {
    let text = shubgo_viewer::read_all_text(Path::new(path), 8 * 1024 * 1024).map_err(io_err)?;
    let html = shubgo_viewer::markdown_to_html(&text);
    Ok(shubgo_viewer::ensure_html_document(&html))
}

pub(crate) fn html_document(path: &str) -> Result<String, CoreError> {
    let text = shubgo_viewer::read_all_text(Path::new(path), 8 * 1024 * 1024).map_err(io_err)?;
    Ok(shubgo_viewer::ensure_html_document(&text))
}

pub(crate) fn document_html(path: &str) -> Result<String, CoreError> {
    let html = shubgo_viewer::office_document_html(Path::new(path)).map_err(io_err)?;
    Ok(shubgo_viewer::ensure_html_document(&html))
}

pub(crate) fn sheets(path: &str) -> Result<Vec<ViewerSheet>, CoreError> {
    let list = shubgo_viewer::spreadsheet_sheets(Path::new(path)).map_err(io_err)?;
    Ok(list
        .into_iter()
        .map(|s| ViewerSheet {
            name: s.name,
            rows: s.rows,
            truncated: s.truncated,
        })
        .collect())
}

pub(crate) fn archive_list(path: &str) -> Result<Vec<ViewerArchiveEntry>, CoreError> {
    let list = shubgo_viewer::archive_list(Path::new(path)).map_err(io_err)?;
    Ok(list
        .into_iter()
        .map(|e| ViewerArchiveEntry {
            index: e.index,
            name: e.name,
            size: e.size,
            is_dir: e.is_dir,
        })
        .collect())
}

pub(crate) fn archive_extract(
    path: &str,
    index: u32,
    dest_dir: &str,
) -> Result<String, CoreError> {
    shubgo_viewer::archive_extract_entry(Path::new(path), index, Path::new(dest_dir))
        .map_err(io_err)
}
