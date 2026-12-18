//! Local viewer engines for ShubGO.
//!
//! All heavy work runs in pure Rust: file-kind detection, streaming text
//! windows for huge files, `syntect` syntax highlighting, Markdown → HTML,
//! Office conversion (`office2pdf` + `calamine`) and archive browsing
//! (`zip`, `sevenz-rust`, `tar`, `flate2`) without extracting the whole archive.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, ThemeSet};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileKind {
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

pub fn extension(file_name: &str) -> String {
    file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Classifies a file by its extension (lowercased, without a leading dot).
pub fn detect_kind(file_name: &str) -> FileKind {
    let ext = extension(file_name);
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "heic" | "heif" | "avif" | "svg"
        | "tif" | "tiff" => FileKind::Image,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "3gp" | "m4v" | "flv" => FileKind::Video,
        "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "amr" => FileKind::Audio,
        "pdf" => FileKind::Pdf,
        "doc" | "docx" | "odt" | "rtf" => FileKind::Document,
        "xls" | "xlsx" | "ods" | "csv" => FileKind::Spreadsheet,
        "ppt" | "pptx" | "odp" => FileKind::Presentation,
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" => FileKind::Archive,
        "md" | "markdown" => FileKind::Markdown,
        "html" | "htm" | "xhtml" => FileKind::Html,
        "rs" | "kt" | "kts" | "java" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp"
        | "hpp" | "cs" | "go" | "swift" | "json" | "yaml" | "yml" | "toml" | "xml" | "css"
        | "scss" | "sql" | "sh" | "bash" | "zsh" | "gradle" | "ini" | "conf" | "cfg" | "bat"
        | "ps1" | "dart" | "rb" | "php" | "lua" | "vue" | "svelte" => FileKind::Code,
        "txt" | "log" | "nfo" | "srt" | "vtt" | "properties" => FileKind::Text,
        _ => FileKind::Other,
    }
}

// ---------------------------------------------------------------------------
// Streaming text windows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextWindow {
    pub text: String,
    pub next_offset: u64,
    pub total_size: u64,
    pub eof: bool,
}

/// Reads a `max_bytes` window starting at `offset` and decodes it as UTF-8.
/// Offsets always advance to a valid UTF-8 boundary so chunks join cleanly.
pub fn read_text_window(
    path: &Path,
    offset: u64,
    max_bytes: usize,
) -> anyhow::Result<TextWindow> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let total_size = file.metadata()?.len();
    let max_bytes = max_bytes.clamp(1024, 4 * 1024 * 1024) as u64;
    let offset = offset.min(total_size);
    file.seek(SeekFrom::Start(offset))?;

    let mut buf = vec![0u8; max_bytes as usize];
    let mut filled = 0usize;
    // Make sure we don't stop in the middle of a multi-byte UTF-8 sequence.
    loop {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
        let trimmed = trim_incomplete_utf8(&buf[..filled]);
        if trimmed == filled || filled == buf.len() {
            break;
        }
    }
    let raw = &buf[..filled];
    let valid_len = trim_incomplete_utf8(raw);
    let text = String::from_utf8_lossy(&raw[..valid_len]).into_owned();
    let next_offset = offset + valid_len as u64;
    let eof = next_offset >= total_size;
    Ok(TextWindow {
        text,
        next_offset,
        total_size,
        eof,
    })
}

/// Returns the length without a trailing incomplete UTF-8 sequence.
fn trim_incomplete_utf8(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(err) => {
            if err.error_len().is_some() {
                // Invalid byte inside: keep everything (lossy decode will handle it).
                bytes.len()
            } else {
                err.valid_up_to()
            }
        }
    }
}

pub fn read_all_text(path: &Path, max_bytes: usize) -> anyhow::Result<String> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

// ---------------------------------------------------------------------------
// Syntax highlighting (syntect)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntaxSpan {
    /// UTF-16 code unit offset in the provided text.
    pub start: u32,
    pub end: u32,
    /// 0xRRGGBB
    pub color: u32,
    pub bold: bool,
    pub italic: bool,
}

static SYNTAX_SET: Lazy<SyntaxSet> = Lazy::new(SyntaxSet::load_defaults_newlines);
static THEME_SET: Lazy<ThemeSet> = Lazy::new(ThemeSet::load_defaults);

/// Highlights `text` using the grammar chosen by the file extension.
/// Offsets are UTF-16 code units (Kotlin/Compose string indices).
pub fn highlight_spans(file_name: &str, text: &str) -> Vec<SyntaxSpan> {
    let ext = extension(file_name);
    let ss = &*SYNTAX_SET;
    let syntax = ss
        .find_syntax_by_extension(&ext)
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let theme = THEME_SET
        .themes
        .get("base16-ocean.dark")
        .or_else(|| THEME_SET.themes.values().next());
    let Some(theme) = theme else {
        return Vec::new();
    };

    let mut h = HighlightLines::new(syntax, theme);
    let mut spans = Vec::new();
    let mut pos: u32 = 0;

    for line in LinesWithEndings::from(text) {
        let Ok(regions) = h.highlight_line(line, ss) else {
            let len = line.encode_utf16().count() as u32;
            pos += len;
            continue;
        };
        for (style, piece) in regions {
            let len = piece.encode_utf16().count() as u32;
            if len == 0 {
                continue;
            }
            let fg = style.foreground;
            let color = ((fg.r as u32) << 16) | ((fg.g as u32) << 8) | (fg.b as u32);
            spans.push(SyntaxSpan {
                start: pos,
                end: pos + len,
                color,
                bold: style.font_style.contains(FontStyle::BOLD),
                italic: style.font_style.contains(FontStyle::ITALIC),
            });
            pos += len;
        }
    }
    spans
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

pub fn markdown_to_html(markdown: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let parser = Parser::new_ext(markdown, options);
    let mut out = String::new();
    html::push_html(&mut out, parser);
    out
}

// ---------------------------------------------------------------------------
// Office: spreadsheets via calamine, documents/presentations via office2pdf
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpreadsheetSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub truncated: bool,
}

const MAX_SHEET_ROWS: usize = 2000;
const MAX_SHEET_COLS: usize = 100;

/// Reads every sheet of XLS/XLSX/ODS/XLSB into string tables.
pub fn spreadsheet_sheets(path: &Path) -> anyhow::Result<Vec<SpreadsheetSheet>> {
    use calamine::{open_workbook_auto, Reader};
    let mut workbook = open_workbook_auto(path)
        .with_context(|| format!("reading spreadsheet {}", path.display()))?;
    let mut sheets = Vec::new();
    for name in workbook.sheet_names() {
        let range = match workbook.worksheet_range(&name) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut rows = Vec::new();
        let mut truncated = false;
        let height = range.rows().count();
        let width = range.width();
        if height > MAX_SHEET_ROWS || width > MAX_SHEET_COLS {
            truncated = true;
        }
        for row in range.rows().take(MAX_SHEET_ROWS) {
            let cells: Vec<String> = row
                .iter()
                .take(MAX_SHEET_COLS)
                .map(cell_to_string)
                .collect();
            rows.push(cells);
        }
        sheets.push(SpreadsheetSheet {
            name,
            rows,
            truncated,
        });
    }
    Ok(sheets)
}

fn cell_to_string(cell: &calamine::Data) -> String {
    use calamine::Data;
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{}", *f as i64)
            } else {
                format!("{f}")
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(dt) => dt.to_string(),
        Data::DateTimeIso(s) => s.to_string(),
        Data::DurationIso(s) => s.to_string(),
        Data::Error(e) => format!("#{e:?}"),
    }
}

/// Converts DOCX/PPTX/ODT/ODP/RTF into HTML fragments for the in-app viewer.
pub fn office_document_html(path: &Path) -> anyhow::Result<String> {
    let ext = extension(&path.to_string_lossy());
    match ext.as_str() {
        "docx" => docx_to_html(path),
        "pptx" => pptx_to_html(path),
        "odt" | "odp" | "ods" => odf_html(path),
        "rtf" => {
            let raw = read_all_text(path, 8 * 1024 * 1024)?;
            Ok(format!("<pre>{}</pre>", html_escape(&rtf_to_text(&raw))))
        }
        "doc" | "ppt" => {
            bail!("Устаревший двоичный формат .{ext} не поддерживается встроенным просмотром")
        }
        _ => bail!("Формат .{ext} не поддерживается"),
    }
}

fn odf_html(path: &Path) -> anyhow::Result<String> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut xml = String::new();
    let mut content = archive
        .by_name("content.xml")
        .map_err(|_| anyhow!("В файле нет content.xml"))?;
    content.read_to_string(&mut xml)?;
    Ok(odf_content_to_html(&xml))
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Reads XML text runs between `<tag ...>` and `</tag>` (simple streaming scan).
fn collect_tag_texts(xml: &str, tag: &str) -> Vec<String> {
    let open_prefix = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start_idx) = rest.find(&open_prefix) {
        let after_open = &rest[start_idx + open_prefix.len()..];
        let Some(gt) = after_open.find('>') else { break };
        let content_start = &after_open[gt + 1..];
        let Some(end_idx) = content_start.find(&close) else { break };
        out.push(xml_unescape(&content_start[..end_idx]));
        rest = &content_start[end_idx + close.len()..];
    }
    out
}

fn docx_to_html(path: &Path) -> anyhow::Result<String> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut xml = String::new();
    let mut doc = archive
        .by_name("word/document.xml")
        .map_err(|_| anyhow!("В DOCX нет word/document.xml"))?;
    doc.read_to_string(&mut xml)?;

    let mut html = String::new();
    // Each paragraph: collect its text runs, tabs and line breaks.
    let mut rest = xml.as_str();
    while let Some(p_idx) = rest.find("<w:p") {
        let after = &rest[p_idx + 3..];
        // Make sure it's <w:p> or <w:p ...>, not <w:pPr> etc.
        let is_para = after
            .chars()
            .next()
            .map(|c| c == '>' || c == ' ' || c == '/' || c == '\t' || c == '\n' || c == '\r')
            .unwrap_or(false);
        if !is_para {
            rest = &rest[p_idx + 3..];
            continue;
        }
        let Some(p_end) = rest[p_idx..].find("</w:p>") else { break };
        let block = &rest[p_idx..p_idx + p_end];
        rest = &rest[p_idx + p_end + 6..];

        let mut text = String::new();
        let mut inner = block;
        loop {
            let next_t = inner.find("<w:t");
            let next_tab = inner.find("<w:tab");
            let next_br = inner.find("<w:br");
            let candidates: Vec<Option<usize>> = vec![next_t, next_tab, next_br];
            let Some((kind, pos)) = [
                (0usize, next_t),
                (1, next_tab),
                (2, next_br),
            ]
            .into_iter()
            .filter_map(|(k, p)| p.map(|p| (k, p)))
            .min_by_key(|(_, p)| *p) else { break };
            let _ = candidates;
            match kind {
                0 => {
                    let after_open = &inner[pos + 4..];
                    let Some(gt) = after_open.find('>') else { break };
                    let content_start = &after_open[gt + 1..];
                    if let Some(end) = content_start.find("</w:t>") {
                        text.push_str(&xml_unescape(&content_start[..end]));
                        inner = &content_start[end + 6..];
                    } else {
                        break;
                    }
                }
                1 => {
                    text.push('\t');
                    inner = &inner[pos + 6..];
                }
                _ => {
                    text.push('\n');
                    inner = &inner[pos + 5..];
                }
            }
        }
        if text.trim().is_empty() {
            continue;
        }
        let mut para = String::new();
        for line in text.split('\n') {
            if !para.is_empty() {
                para.push_str("<br>");
            }
            para.push_str(&html_escape(line));
        }
        html.push_str(&format!("<p>{para}</p>"));
    }
    if html.is_empty() {
        html.push_str("<p>Документ пуст или не содержит текста</p>");
    }
    Ok(html)
}

fn pptx_to_html(path: &Path) -> anyhow::Result<String> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut slides: Vec<(u32, String)> = Vec::new();
    for i in 0..archive.len() {
        let name = archive.by_index(i)?.name().to_string();
        if let Some(rest) = name.strip_prefix("ppt/slides/slide") {
            if let Some(num) = rest.strip_suffix(".xml") {
                if let Ok(n) = num.parse::<u32>() {
                    slides.push((n, name));
                }
            }
        }
    }
    slides.sort_by_key(|(n, _)| *n);
    let mut html = String::new();
    for (num, name) in slides {
        let mut xml = String::new();
        if let Ok(mut entry) = archive.by_name(&name) {
            let _ = entry.read_to_string(&mut xml);
        }
        html.push_str(&format!("<h2>Слайд {num}</h2>"));
        let mut rest = xml.as_str();
        while let Some(p_idx) = rest.find("<a:p") {
            let after = &rest[p_idx + 3..];
            let is_para = after
                .chars()
                .next()
                .map(|c| c == '>' || c == ' ' || c == '/')
                .unwrap_or(false);
            if !is_para {
                rest = &rest[p_idx + 3..];
                continue;
            }
            let Some(p_end) = rest[p_idx..].find("</a:p>") else { break };
            let block = &rest[p_idx..p_idx + p_end];
            rest = &rest[p_idx + p_end + 6..];
            let texts = collect_tag_texts(block, "a:t");
            let joined: String = texts.concat();
            if !joined.trim().is_empty() {
                html.push_str(&format!("<p>{}</p>", html_escape(&joined)));
            }
        }
    }
    if html.is_empty() {
        html.push_str("<p>Презентация пуста или не содержит текста</p>");
    }
    Ok(html)
}

fn rtf_to_text(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.peek().copied() {
                Some('\\') | Some('{') | Some('}') => {
                    out.push(chars.next().unwrap());
                }
                Some('\'') => {
                    chars.next();
                    let hex: String = chars.by_ref().take(2).collect();
                    if let Ok(b) = u8::from_str_radix(&hex, 16) {
                        out.push(b as char);
                    }
                }
                Some('~') => {
                    chars.next();
                    out.push(' ');
                }
                Some('\n') | Some('\r') => {
                    out.push('\n');
                }
                Some(ch) if ch.is_ascii_alphabetic() => {
                    let mut word = String::new();
                    while let Some(c2) = chars.peek().copied() {
                        if c2.is_ascii_alphabetic() {
                            word.push(c2);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    // Optional numeric parameter.
                    let mut param = String::new();
                    if chars.peek() == Some(&'-') {
                        param.push(chars.next().unwrap());
                    }
                    while let Some(c2) = chars.peek().copied() {
                        if c2.is_ascii_digit() {
                            param.push(c2);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                    match word.as_str() {
                        "par" | "line" => out.push('\n'),
                        "tab" => out.push('\t'),
                        _ => {}
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            '{' | '}' => {}
            '\r' | '\n' => {}
            other => out.push(other),
        }
    }
    out
}

fn odf_content_to_html(xml: &str) -> String {
    // Very small XML-to-HTML text extractor for LibreOffice content.xml.
    let mut html = String::new();
    let mut text = String::new();
    let mut in_p = false;
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let mut tag_open = false;
    let mut current_tag = String::new();
    let mut skip_depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                tag_open = true;
                current_tag.clear();
                i += 1;
            }
            b'>' => {
                if tag_open {
                    let closing = current_tag.starts_with('/');
                    let name = current_tag
                        .trim_start_matches('/')
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_string();
                    let self_closing = current_tag.ends_with('/');
                    if name == "text:p" || name == "text:h" {
                        if !closing {
                            if skip_depth == 0 {
                                in_p = true;
                                text.clear();
                            }
                        } else if in_p && skip_depth == 0 {
                            in_p = false;
                            html.push_str("<p>");
                            html.push_str(&html_escape(&text));
                            html.push_str("</p>");
                        }
                    } else if name == "text:s" && in_p && skip_depth == 0 {
                        text.push(' ');
                    } else if name == "text:tab" && in_p && skip_depth == 0 {
                        text.push('\t');
                    } else if name == "text:line-break" && in_p && skip_depth == 0 {
                        text.push('\n');
                    }
                    if !closing && !self_closing && (name == "office:automatic-styles" || name == "office:scripts") {
                        skip_depth += 1;
                    } else if closing && (name == "office:automatic-styles" || name == "office:scripts") {
                        skip_depth = skip_depth.saturating_sub(1);
                    }
                    tag_open = false;
                }
                i += 1;
            }
            b if tag_open => {
                current_tag.push(b as char);
                i += 1;
            }
            _ => {
                if in_p && skip_depth == 0 {
                    // Decode UTF-8 char by char.
                    if let Some(ch) = xml[i..].chars().next() {
                        text.push(ch);
                        i += ch.len_utf8();
                        continue;
                    }
                }
                i += 1;
            }
        }
    }
    if html.trim().is_empty() {
        html.push_str("<p>Документ пуст или не содержит текста</p>");
    }
    html
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}

pub fn ensure_html_document(fragment_or_doc: &str) -> String {
    let trimmed = fragment_or_doc.trim_start();
    if trimmed.to_ascii_lowercase().starts_with("<!doctype") || trimmed.starts_with("<html") {
        return fragment_or_doc.to_string();
    }
    format!(
        "<!doctype html><html lang=\"ru\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>\
         body{{background:#0b1020;color:#e8ecf7;font:15px/1.55 system-ui,sans-serif;padding:14px;}}\
         a{{color:#7aa7ff;}} pre{{background:#141b31;padding:12px;border-radius:10px;overflow:auto;}}\
         table{{border-collapse:collapse;}}td,th{{border:1px solid #2a3558;padding:4px 8px;}}\
         </style></head><body>{fragment_or_doc}</body></html>"
    )
}

// ---------------------------------------------------------------------------
// Archives: zip / 7z / tar / tar.gz / gz
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub index: u32,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

pub fn archive_list(path: &Path) -> anyhow::Result<Vec<ArchiveEntry>> {
    let ext = extension(&path.to_string_lossy());
    match ext.as_str() {
        "zip" => zip_list(path),
        "7z" => sevenz_list(path),
        "tar" => tar_list(path),
        "gz" | "tgz" => {
            if ext == "tgz" || path.to_string_lossy().to_ascii_lowercase().ends_with(".tar.gz") {
                tar_list(path)
            } else {
                Ok(vec![ArchiveEntry {
                    index: 0,
                    name: gz_entry_name(path),
                    size: 0,
                    is_dir: false,
                }])
            }
        }
        _ => bail!("Архивы .{ext} пока не поддерживаются"),
    }
}

pub fn archive_extract_entry(path: &Path, index: u32, dest_dir: &Path) -> anyhow::Result<String> {
    let ext = extension(&path.to_string_lossy());
    std::fs::create_dir_all(dest_dir)?;
    let (entry_name, is_tar) = match ext.as_str() {
        "zip" => {
            let (name, _) = zip_extract(path, index, dest_dir)?;
            return Ok(name);
        }
        "7z" => {
            let name = sevenz_extract(path, index, dest_dir)?;
            return Ok(name);
        }
        "tar" | "tgz" | "gz" => {
            let is_tar = ext == "tar"
                || ext == "tgz"
                || path.to_string_lossy().to_ascii_lowercase().ends_with(".tar.gz");
            (String::new(), is_tar)
        }
        _ => bail!("Архивы .{ext} пока не поддерживаются"),
    };
    let _ = entry_name;
    if is_tar {
        tar_extract(path, index, dest_dir)
    } else {
        gz_extract(path, dest_dir)
    }
}

fn safe_rel_path(name: &str) -> PathBuf {
    let cleaned: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    let joined = cleaned.join("/");
    if joined.is_empty() {
        PathBuf::from("extracted.bin")
    } else {
        PathBuf::from(joined)
    }
}

fn zip_list(path: &Path) -> anyhow::Result<Vec<ArchiveEntry>> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut out = Vec::new();
    for i in 0..archive.len() as u32 {
        let entry = archive.by_index(i as usize)?;
        out.push(ArchiveEntry {
            index: i,
            name: entry.name().to_string(),
            size: entry.size(),
            is_dir: entry.is_dir(),
        });
    }
    Ok(out)
}

fn zip_extract(path: &Path, index: u32, dest_dir: &Path) -> anyhow::Result<(String, PathBuf)> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut entry = archive.by_index(index as usize)?;
    let rel = safe_rel_path(entry.name());
    let target = dest_dir.join(&rel);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = File::create(&target)?;
    std::io::copy(&mut entry, &mut out)?;
    Ok((entry.name().to_string(), target))
}

fn sevenz_list(path: &Path) -> anyhow::Result<Vec<ArchiveEntry>> {
    use sevenz_rust::SevenZReader;
    let reader = SevenZReader::open(path, sevenz_rust::Password::empty())
        .with_context(|| format!("reading 7z {}", path.display()))?;
    let mut out = Vec::new();
    for (i, entry) in reader.archive().files.iter().enumerate() {
        out.push(ArchiveEntry {
            index: i as u32,
            name: entry.name().to_string(),
            size: entry.size(),
            is_dir: entry.is_directory(),
        });
    }
    Ok(out)
}

fn sevenz_extract(path: &Path, index: u32, dest_dir: &Path) -> anyhow::Result<String> {
    use sevenz_rust::SevenZReader;
    let mut reader = SevenZReader::open(path, sevenz_rust::Password::empty())?;
    let mut target_name = String::new();
    let mut counter = 0u32;
    let mut io_err: Option<anyhow::Error> = None;
    let dest_dir_owned = dest_dir.to_path_buf();
    reader.for_each_entries(|entry, rd| {
        let current = counter;
        counter += 1;
        if entry.is_directory() || current != index {
            return Ok(true);
        }
        let rel = safe_rel_path(entry.name());
        let target = dest_dir_owned.join(&rel);
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                io_err = Some(e.into());
                return Ok(false);
            }
        }
        match File::create(&target) {
            Ok(mut out) => {
                if let Err(e) = std::io::copy(rd, &mut out) {
                    io_err = Some(e.into());
                    return Ok(false);
                }
                target_name = target.to_string_lossy().into_owned();
            }
            Err(e) => {
                io_err = Some(e.into());
                return Ok(false);
            }
        }
        Ok(false)
    })?;
    if let Some(err) = io_err {
        return Err(err);
    }
    if target_name.is_empty() {
        bail!("Запись архива не найдена");
    }
    Ok(target_name)
}

fn open_tar(path: &Path) -> anyhow::Result<Box<dyn Read>> {
    let file = File::open(path)?;
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".gz") || lower.ends_with(".tgz") {
        Ok(Box::new(flate2::read::GzDecoder::new(file)))
    } else {
        Ok(Box::new(file))
    }
}

fn tar_list(path: &Path) -> anyhow::Result<Vec<ArchiveEntry>> {
    let reader = open_tar(path)?;
    let mut archive = tar::Archive::new(reader);
    let mut out = Vec::new();
    for (i, entry) in archive.entries()?.enumerate() {
        let entry = entry?;
        let header = entry.header();
        let name = entry
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push(ArchiveEntry {
            index: i as u32,
            name,
            size: header.size().unwrap_or(0),
            is_dir: header.entry_type().is_dir(),
        });
    }
    Ok(out)
}

fn tar_extract(path: &Path, index: u32, dest_dir: &Path) -> anyhow::Result<String> {
    let reader = open_tar(path)?;
    let mut archive = tar::Archive::new(reader);
    for (i, entry) in archive.entries()?.enumerate() {
        if i as u32 != index {
            continue;
        }
        let mut entry = entry?;
        let name = entry
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "file".to_string());
        let rel = safe_rel_path(&name);
        let target = dest_dir.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&target)?;
        std::io::copy(&mut entry, &mut out)?;
        return Ok(target.to_string_lossy().into_owned());
    }
    bail!("Запись архива не найдена");
}

fn gz_entry_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    name.strip_suffix(".gz")
        .or_else(|| name.strip_suffix(".GZ"))
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{name}.out"))
}

fn gz_extract(path: &Path, dest_dir: &Path) -> anyhow::Result<String> {
    let file = File::open(path)?;
    let mut decoder = flate2::read::GzDecoder::new(file);
    let target = dest_dir.join(gz_entry_name(path));
    let mut out = File::create(&target)?;
    std::io::copy(&mut decoder, &mut out)?;
    Ok(target.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn classifies_common_extensions() {
        assert_eq!(detect_kind("photo.JPG"), FileKind::Image);
        assert_eq!(detect_kind("movie.mp4"), FileKind::Video);
        assert_eq!(detect_kind("report.docx"), FileKind::Document);
        assert_eq!(detect_kind("budget.xlsx"), FileKind::Spreadsheet);
        assert_eq!(detect_kind("slides.pptx"), FileKind::Presentation);
        assert_eq!(detect_kind("archive.zip"), FileKind::Archive);
        assert_eq!(detect_kind("main.rs"), FileKind::Code);
        assert_eq!(detect_kind("README.md"), FileKind::Markdown);
        assert_eq!(detect_kind("page.html"), FileKind::Html);
        assert_eq!(detect_kind("notes.txt"), FileKind::Text);
        assert_eq!(detect_kind("README"), FileKind::Other);
    }

    #[test]
    fn streams_text_windows() {
        let dir = std::env::temp_dir().join(format!("shubgo-viewer-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.txt");
        let content: String = (0..5000).map(|i| format!("строка {i} 😀\n")).collect();
        std::fs::write(&p, &content).unwrap();

        let mut offset = 0u64;
        let mut rebuilt = String::new();
        loop {
            let w = read_text_window(&p, offset, 1024).unwrap();
            assert!(w.text.encode_utf16().count() < 1024 || w.eof);
            rebuilt.push_str(&w.text);
            offset = w.next_offset;
            if w.eof {
                break;
            }
        }
        assert_eq!(rebuilt, content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn highlights_rust_code() {
        let spans = highlight_spans("main.rs", "fn main() {\n    println!(\"hi\");\n}\n");
        assert!(!spans.is_empty());
        let total: u32 = spans.iter().map(|s| s.end - s.start).sum();
        assert_eq!(total as usize, "fn main() {\n    println!(\"hi\");\n}\n".encode_utf16().count());
        // Ensure spans are ordered and contiguous.
        let mut cursor = 0u32;
        for s in &spans {
            assert_eq!(s.start, cursor);
            cursor = s.end;
        }
    }

    #[test]
    fn converts_markdown() {
        let html = markdown_to_html("# Привет\n\n- раз\n- два\n\n**жирный**");
        assert!(html.contains("<h1>"));
        assert!(html.contains("<ul>"));
        assert!(html.contains("<strong>"));
    }

    #[test]
    fn browses_zip_without_extraction() {
        let dir = std::env::temp_dir().join(format!("shubgo-viewer-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive_path = dir.join("test.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("folder/hello.txt", opts).unwrap();
            zw.write_all(b"hello from zip").unwrap();
            zw.finish().unwrap();
        }
        let entries = archive_list(&archive_path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "folder/hello.txt");
        assert_eq!(entries[0].size, 14);

        let out_dir = dir.join("out");
        let (name, path) = zip_extract(&archive_path, 0, &out_dir).unwrap();
        assert_eq!(name, "folder/hello.txt");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "hello from zip");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browses_tar_gz() {
        let dir = std::env::temp_dir().join(format!("shubgo-viewer-tgz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive_path = dir.join("test.tar.gz");

        // Build a tiny tar in memory, then gzip it.
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let data = b"tar file content";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, "inner/data.txt", &data[..]).unwrap();
            builder.finish().unwrap();
        }
        let mut gz = flate2::write::GzEncoder::new(File::create(&archive_path).unwrap(), flate2::Compression::default());
        gz.write_all(&tar_bytes).unwrap();
        gz.finish().unwrap();

        let entries = archive_list(&archive_path).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "inner/data.txt");

        let out_dir = dir.join("out");
        let extracted = tar_extract(&archive_path, 0, &out_dir).unwrap();
        assert_eq!(std::fs::read_to_string(extracted).unwrap(), "tar file content");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
