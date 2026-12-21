use flate2::read::ZlibDecoder;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;
use windows::core::HSTRING;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Storage::StorageFile;
use zip::ZipArchive;

pub const MAX_PREVIEW_BYTES: usize = 40 * 1024 * 1024;
pub const MAX_TEXT_PREVIEW_BYTES: usize = 64 * 1024;
pub const MAX_EXTRACT_CHARS: usize = 120_000;

pub fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".png" | ".jpg" | ".jpeg" | ".bmp" | ".gif" | ".webp" | ".ico"
    )
}

pub fn is_archive_ext(ext: &str) -> bool {
    matches!(ext, ".zip" | ".nupkg" | ".jar" | ".apk" | ".whl")
}

pub fn is_media_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".mp4"
            | ".mkv"
            | ".avi"
            | ".wmv"
            | ".mov"
            | ".m4v"
            | ".mp3"
            | ".wav"
            | ".flac"
            | ".m4a"
            | ".aac"
            | ".wma"
    )
}

pub fn is_office_ooxml_ext(ext: &str) -> bool {
    matches!(ext, ".docx" | ".xlsx" | ".pptx" | ".wps" | ".et" | ".dps")
}

pub fn is_code_or_text_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".cs"
            | ".py"
            | ".js"
            | ".ts"
            | ".jsx"
            | ".tsx"
            | ".java"
            | ".go"
            | ".rs"
            | ".c"
            | ".cpp"
            | ".h"
            | ".hpp"
            | ".json"
            | ".xml"
            | ".xaml"
            | ".csproj"
            | ".yaml"
            | ".yml"
            | ".toml"
            | ".ini"
            | ".conf"
            | ".config"
            | ".html"
            | ".htm"
            | ".css"
            | ".scss"
            | ".sql"
            | ".ps1"
            | ".bat"
            | ".cmd"
            | ".sh"
            | ".md"
            | ".markdown"
            | ".log"
            | ".txt"
            | ".csv"
            | ".tsv"
            | ".reg"
            | ".sln"
    )
}

pub fn is_rich_doc_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".docx" | ".doc" | ".wps" | ".xlsx" | ".xls" | ".et" | ".pptx" | ".ppt" | ".dps" | ".pdf"
    )
}

pub fn is_plain_doc_ext(ext: &str) -> bool {
    matches!(ext, ".txt" | ".md" | ".markdown" | ".rtf" | ".csv")
}

pub fn is_common_doc_ext(ext: &str) -> bool {
    is_rich_doc_ext(ext) || is_plain_doc_ext(ext)
}

pub fn is_source_code_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".cs"
            | ".py"
            | ".js"
            | ".ts"
            | ".jsx"
            | ".tsx"
            | ".java"
            | ".go"
            | ".rs"
            | ".c"
            | ".cpp"
            | ".h"
            | ".hpp"
            | ".sql"
            | ".ps1"
            | ".bat"
            | ".cmd"
            | ".sh"
            | ".vue"
            | ".xaml"
            | ".csproj"
            | ".sln"
    )
}

pub fn is_searchable_ext(ext: &str) -> bool {
    is_common_doc_ext(ext) || is_code_or_text_ext(ext) || is_source_code_ext(ext)
}

pub fn is_searchable_document(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    is_searchable_ext(&ext)
}

/// Sequential in-memory read (prevents Cloud Filter / WPS Cloud reverse-seek ZIP corruption)
pub fn read_file_to_memory(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let f = fs::File::open(path)?;
    let mut buf = Vec::new();
    f.take(max_bytes as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

pub fn decode_text_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    cow.into_owned()
}

pub fn extract_text_for_search(path: &Path, max_chars: usize) -> Option<String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();
    let meta = fs::metadata(path).ok()?;
    if meta.len() == 0 {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
        const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
        const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
        let attrs = meta.file_attributes();
        if (attrs & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)) != 0 {
            return None;
        }
    }

    // Sniff magic bytes so misnamed / multi-version DOC/DOCX/WPS/RTF/PDF/Excel files are handled accurately
    let mut head = [0u8; 32];
    let head_len = fs::File::open(path)
        .ok()
        .and_then(|mut f| f.read(&mut head).ok())
        .unwrap_or(0);
    let head_trim = trim_ascii_leading(&head[..head_len]);

    // 1. RTF (often saved with .rtf or disguised as .doc/.wps)
    if head_trim.starts_with(b"{\\rtf") {
        let bytes = read_file_to_memory(path, 4 * 1024 * 1024).ok()?;
        let txt = extract_rtf_text(&bytes, max_chars);
        return if txt.trim().is_empty() { None } else { Some(txt) };
    }

    // 2. OLE2 binary (.doc / .xls / .ppt / old .wps / compatibility .docx)
    if head_len >= 4 && head[..4] == [0xD0, 0xCF, 0x11, 0xE0] {
        let bytes = read_file_to_memory(path, 6 * 1024 * 1024).ok()?;
        let txt = extract_ole2_text(&bytes, max_chars);
        return if txt.trim().is_empty() { None } else { Some(txt) };
    }

    // 3. OOXML ZIP (.docx / .xlsx / .pptx / .wps / .et / .dps / zip-based office)
    if head_len >= 4 && head[..4] == [0x50, 0x4B, 0x03, 0x04] {
        if meta.len() > 16 * 1024 * 1024 {
            return None;
        }
        if let Ok(file) = fs::File::open(path) {
            if let Ok(mut zip) = ZipArchive::new(BufReader::new(file)) {
                if let Some(txt) = extract_ooxml_text_from_zip(&mut zip, &ext, max_chars) {
                    if !txt.trim().is_empty() {
                        return Some(txt);
                    }
                }
            }
        }
        if meta.len() <= 8 * 1024 * 1024 {
            if let Ok(bytes) = read_file_to_memory(path, 8 * 1024 * 1024) {
                if let Ok(mut zip) = ZipArchive::new(Cursor::new(bytes.as_slice())) {
                    return extract_ooxml_text_from_zip(&mut zip, &ext, max_chars);
                }
            }
        }
        return None;
    }

    // 4. PDF (any version 1.x - 2.0)
    if head_trim.starts_with(b"%PDF") || ext == ".pdf" {
        if meta.len() > 24 * 1024 * 1024 {
            return None;
        }
        let bytes = read_file_to_memory(path, 10 * 1024 * 1024).ok()?;
        let txt = extract_pdf_text(&bytes, max_chars);
        return if txt.trim().is_empty() { None } else { Some(txt) };
    }

    // 5. XML / HTML saved as .doc / .xls (Word 2003 XML or MHT/HTML table exports from WPS/Excel)
    if matches!(ext.as_str(), ".doc" | ".docx" | ".wps" | ".xls" | ".xlsx" | ".et")
        && (head_trim.starts_with(b"<") || head_trim.starts_with(&[0xEF, 0xBB, 0xBF, b'<']))
    {
        let bytes = read_file_to_memory(path, 4 * 1024 * 1024).ok()?;
        let s = decode_text_bytes(&bytes);
        let mut out = String::new();
        collect_xml_text_elements(&s, &mut out, max_chars);
        if out.trim().is_empty() {
            out = strip_markup_text(&s, max_chars);
        }
        return if out.trim().is_empty() { None } else { Some(out) };
    }

    // 6. Plain text / Markdown / CSV / RTF-by-ext / Code
    if is_plain_doc_ext(&ext) || is_code_or_text_ext(&ext) {
        let bytes = read_file_to_memory(path, 512 * 1024).ok()?;
        let s = decode_text_bytes(&bytes);
        return Some(s.chars().take(max_chars).collect());
    }

    None
}

fn trim_ascii_leading(b: &[u8]) -> &[u8] {
    let i = b.iter().position(|&c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    &b[i..]
}

fn strip_markup_text(src: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut count = 0usize;
    for ch in src.chars() {
        if count >= max_chars {
            break;
        }
        if ch == '<' {
            in_tag = true;
            if !out.ends_with(' ') && !out.ends_with('\n') && !out.is_empty() {
                out.push(' ');
                count += 1;
            }
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
            count += 1;
        }
    }
    out
}

// =========================================================================
// Structured Preview Models
// =========================================================================

#[derive(Debug, Clone)]
pub enum OfficeBlock {
    Heading(String),
    Paragraph(String),
    Table(Vec<Vec<String>>),
}

#[derive(Debug, Clone)]
pub struct ArchiveEntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed: u64,
}

#[derive(Debug, Clone)]
pub enum RichPreview {
    Text {
        text: String,
        is_code: bool,
        truncated: bool,
    },
    Image {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
        orig_w: u32,
        orig_h: u32,
    },
    Archive {
        entries: Vec<ArchiveEntryInfo>,
        total_files: usize,
        total_size: u64,
        total_compressed: u64,
    },
    Office {
        blocks: Vec<OfficeBlock>,
        notice: String,
    },
    Pdf {
        page_index: u32,
        page_count: u32,
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
    Media {
        path: String,
        ext: String,
    },
    Message(String),
}

pub fn build_preview(path: &Path, pdf_page: u32) -> RichPreview {
    if path.is_dir() {
        return build_dir_preview(path);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))
        .unwrap_or_default();

    if is_image_ext(&ext) {
        return build_image_preview(path);
    }
    if is_archive_ext(&ext) {
        return build_archive_preview(path);
    }
    if is_code_or_text_ext(&ext) {
        return build_text_preview(path, &ext);
    }
    if is_media_ext(&ext) {
        return RichPreview::Media {
            path: path.to_string_lossy().into_owned(),
            ext,
        };
    }
    if is_office_ooxml_ext(&ext) {
        return build_office_preview(path, &ext);
    }
    if matches!(ext.as_str(), ".doc" | ".xls" | ".ppt" | ".rtf") {
        if let Some(txt) = extract_text_for_search(path, 16_000) {
            let mut lines: Vec<&str> = txt.lines().take(300).collect();
            let truncated = txt.lines().count() > 300;
            let joined: String = lines.drain(..).collect::<Vec<_>>().join("\n");
            return RichPreview::Text {
                text: joined.chars().take(16_000).collect(),
                is_code: false,
                truncated,
            };
        }
    }
    if ext == ".pdf" {
        return build_pdf_preview(path, pdf_page);
    }
    RichPreview::Message(format!("暂不支持此格式预览（{}）\n按 Enter 使用默认程序打开", ext))
}

fn build_dir_preview(path: &Path) -> RichPreview {
    let mut lines = Vec::new();
    if let Ok(rd) = fs::read_dir(path) {
        for ent in rd.flatten().take(120) {
            let is_dir = ent.metadata().map(|m| m.is_dir()).unwrap_or(false);
            let name = ent.file_name().to_string_lossy().into_owned();
            lines.push(format!("{} {}", if is_dir { "📁" } else { "📄" }, name));
        }
    }
    if lines.is_empty() {
        RichPreview::Message("（空文件夹）".to_string())
    } else {
        RichPreview::Text {
            text: lines.join("\n"),
            is_code: false,
            truncated: lines.len() >= 120,
        }
    }
}

fn build_image_preview(path: &Path) -> RichPreview {
    let Ok(bytes) = read_file_to_memory(path, MAX_PREVIEW_BYTES) else {
        return RichPreview::Message("无法读取图片文件".to_string());
    };
    let Ok(img) = image::load_from_memory(&bytes) else {
        return RichPreview::Message("图片解码失败".to_string());
    };
    let orig_w = img.width();
    let orig_h = img.height();
    let resized = if orig_w > 1000 || orig_h > 1000 {
        img.thumbnail(1000, 1000).to_rgba8()
    } else {
        img.to_rgba8()
    };
    let (w, h) = resized.dimensions();
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for px in resized.pixels() {
        let a = px[3] as u16;
        bgra.push(((px[2] as u16 * a) / 255) as u8);
        bgra.push(((px[1] as u16 * a) / 255) as u8);
        bgra.push(((px[0] as u16 * a) / 255) as u8);
        bgra.push(px[3]);
    }
    RichPreview::Image {
        width: w,
        height: h,
        bgra,
        orig_w,
        orig_h,
    }
}

fn build_text_preview(path: &Path, ext: &str) -> RichPreview {
    let Ok(bytes) = read_file_to_memory(path, MAX_TEXT_PREVIEW_BYTES) else {
        return RichPreview::Message("无法读取文件内容".to_string());
    };
    let full = decode_text_bytes(&bytes);
    let mut lines: Vec<&str> = full.lines().take(300).collect();
    let truncated = bytes.len() >= MAX_TEXT_PREVIEW_BYTES || full.lines().count() > 300;
    let joined: String = lines.drain(..).collect::<Vec<_>>().join("\n");
    let text: String = joined.chars().take(16_000).collect();
    let is_code = !matches!(ext, ".txt" | ".log" | ".csv" | ".tsv");
    RichPreview::Text {
        text,
        is_code,
        truncated,
    }
}

fn read_archive_entries<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
) -> (Vec<ArchiveEntryInfo>, usize, u64, u64) {
    let total_files = zip.len();
    let mut entries = Vec::with_capacity(total_files.min(250));
    let mut total_size = 0u64;
    let mut total_compressed = 0u64;
    let stat_limit = total_files.min(2000);
    for i in 0..stat_limit {
        if let Ok(f) = zip.by_index_raw(i) {
            total_size = total_size.saturating_add(f.size());
            total_compressed = total_compressed.saturating_add(f.compressed_size());
            if entries.len() < 250 {
                let raw_name = decode_text_bytes(f.name_raw());
                let disp_name = if f.encrypted() {
                    format!("🔒 {}", raw_name)
                } else {
                    raw_name
                };
                entries.push(ArchiveEntryInfo {
                    name: disp_name,
                    is_dir: f.is_dir(),
                    size: f.size(),
                    compressed: f.compressed_size(),
                });
            }
        }
    }
    (entries, total_files, total_size, total_compressed)
}

fn build_archive_preview(path: &Path) -> RichPreview {
    let Ok(file) = fs::File::open(path) else {
        return RichPreview::Message("无法打开压缩包文件".to_string());
    };
    let meta_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if let Ok(mut zip) = ZipArchive::new(BufReader::new(file)) {
        let (entries, total_files, total_size, total_compressed) = read_archive_entries(&mut zip);
        return RichPreview::Archive {
            entries,
            total_files,
            total_size,
            total_compressed,
        };
    }
    // Fallback for Cloud Filter / placeholder streams if reasonably small (<= 16 MB)
    if meta_len <= 16 * 1024 * 1024 {
        if let Ok(bytes) = read_file_to_memory(path, 16 * 1024 * 1024) {
            if let Ok(mut zip) = ZipArchive::new(Cursor::new(bytes)) {
                let (entries, total_files, total_size, total_compressed) =
                    read_archive_entries(&mut zip);
                return RichPreview::Archive {
                    entries,
                    total_files,
                    total_size,
                    total_compressed,
                };
            }
        }
    }
    // Check magic header before reporting generic corruption
    if let Ok(mut fh) = fs::File::open(path) {
        let mut head = [0u8; 8];
        if let Ok(n) = fh.read(&mut head) {
            if n >= 4 && &head[..4] == b"Rar!" {
                return RichPreview::Message("该文件为 RAR 格式，暂不支持直接预览列表，请按 Enter 使用解压软件打开".to_string());
            }
            if n >= 6 && &head[..6] == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C] {
                return RichPreview::Message("该文件为 7z 格式，暂不支持直接预览列表，请按 Enter 使用解压软件打开".to_string());
            }
            if n >= 2 && head[0] == 0x1F && head[1] == 0x8B {
                return RichPreview::Message("该文件为 GZip 压缩格式，请按 Enter 使用解压软件打开".to_string());
            }
        }
    }
    RichPreview::Message("无法解析该压缩包目录（可能格式损坏、分卷或加密隐藏了文件名）".to_string())
}

fn build_office_preview(path: &Path, ext: &str) -> RichPreview {
    let Ok(bytes) = read_file_to_memory(path, MAX_PREVIEW_BYTES) else {
        return RichPreview::Message("无法读取 Office 文档".to_string());
    };
    if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return RichPreview::Office {
            blocks: Vec::new(),
            notice: "旧版 OLE2 二进制格式（.doc/.xls/.ppt），请按 Enter 使用 Office / WPS 打开".to_string(),
        };
    }
    let Ok(mut zip) = ZipArchive::new(Cursor::new(bytes)) else {
        return RichPreview::Message("Office 文档解析失败（可能已加密或损坏）".to_string());
    };
    match ext {
        ".docx" | ".wps" => parse_docx_blocks(&mut zip, 18_000, 40),
        ".xlsx" | ".et" => parse_xlsx_blocks(&mut zip),
        ".pptx" | ".dps" => parse_pptx_blocks(&mut zip),
        _ => RichPreview::Message("不支持的 Office 格式".to_string()),
    }
}

fn parse_docx_blocks<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    max_chars: usize,
    max_tbl_rows: usize,
) -> RichPreview {
    let mut xml_parts: Vec<String> = Vec::new();
    let mut names: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|n| {
            n == "word/document.xml"
                || (n.starts_with("word/header") && n.ends_with(".xml"))
                || (n.starts_with("word/footer") && n.ends_with(".xml"))
        })
        .collect();
    names.sort_by_key(|n| if n == "word/document.xml" { 0 } else { 1 });
    if names.is_empty() {
        return RichPreview::Message("未找到 word/document.xml".to_string());
    }
    for n in names {
        if let Ok(mut part) = zip.by_name(&n) {
            let mut xml = String::new();
            let _ = part.read_to_string(&mut xml);
            if !xml.is_empty() {
                xml_parts.push(xml);
            }
        }
    }

    let mut blocks = Vec::new();
    let mut budget = max_chars;

    for xml in &xml_parts {
        if budget == 0 {
            break;
        }
        let mut reader = Reader::from_str(xml);
        let mut in_tbl = false;
        let mut cur_table: Vec<Vec<String>> = Vec::new();
        let mut cur_row: Vec<String> = Vec::new();
        let mut cur_cell = String::new();
        let mut cur_para = String::new();
        let mut is_heading = false;
        let mut in_t = false;

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let qn = e.name();
                    let name = local_name(qn.as_ref());
                    match name {
                        b"tbl" => {
                            in_tbl = true;
                            cur_table.clear();
                        }
                        b"tr" if in_tbl => cur_row.clear(),
                        b"tc" if in_tbl => cur_cell.clear(),
                        b"p" if !in_tbl => {
                            cur_para.clear();
                            is_heading = false;
                        }
                        b"t" => in_t = true,
                        _ => {}
                    }
                }
                Ok(Event::Empty(e)) => {
                    let qn = e.name();
                    let name = local_name(qn.as_ref());
                    if name == b"pStyle" {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == b"val" {
                                let val = String::from_utf8_lossy(&attr.value);
                                if val.contains("Heading")
                                    || val.contains("Title")
                                    || val == "1"
                                    || val == "2"
                                {
                                    is_heading = true;
                                }
                            }
                        }
                    }
                }
                Ok(Event::Text(e)) if in_t => {
                    let t = decode_xml_text(e.as_ref());
                    if in_tbl {
                        cur_cell.push_str(&t);
                    } else {
                        cur_para.push_str(&t);
                    }
                }
                Ok(Event::CData(e)) if in_t => {
                    let t = String::from_utf8_lossy(e.as_ref());
                    if in_tbl {
                        cur_cell.push_str(&t);
                    } else {
                        cur_para.push_str(&t);
                    }
                }
                Ok(Event::End(e)) => {
                    let qn = e.name();
                    let name = local_name(qn.as_ref());
                    match name {
                        b"t" => in_t = false,
                        b"tc" if in_tbl => {
                            if cur_row.len() < 16 {
                                cur_row.push(cur_cell.trim().to_string());
                            }
                        }
                        b"tr" if in_tbl => {
                            if cur_table.len() < max_tbl_rows && !cur_row.is_empty() {
                                cur_table.push(std::mem::take(&mut cur_row));
                            }
                        }
                        b"tbl" if in_tbl => {
                            in_tbl = false;
                            if !cur_table.is_empty() {
                                blocks.push(OfficeBlock::Table(std::mem::take(&mut cur_table)));
                            }
                        }
                        b"p" if !in_tbl => {
                            let p = cur_para.trim().to_string();
                            if !p.is_empty() {
                                budget = budget.saturating_sub(p.chars().count());
                                if is_heading {
                                    blocks.push(OfficeBlock::Heading(p));
                                } else {
                                    blocks.push(OfficeBlock::Paragraph(p));
                                }
                                if budget == 0 {
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }
    RichPreview::Office {
        blocks,
        notice: String::new(),
    }
}

fn parse_xlsx_blocks<R: Read + std::io::Seek>(zip: &mut ZipArchive<R>) -> RichPreview {
    // 1. Read shared strings
    let mut shared: Vec<String> = Vec::new();
    if let Ok(mut ss) = zip.by_name("xl/sharedStrings.xml") {
        let mut xml = String::new();
        let _ = ss.read_to_string(&mut xml);
        let mut reader = Reader::from_str(&xml);
        let mut in_si = false;
        let mut in_t = false;
        let mut cur = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                    b"si" => {
                        in_si = true;
                        cur.clear();
                    }
                    b"t" if in_si => in_t = true,
                    _ => {}
                },
                Ok(Event::Text(e)) if in_t => {
                    cur.push_str(&decode_xml_text(e.as_ref()));
                }
                Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                    b"t" => in_t = false,
                    b"si" => {
                        in_si = false;
                        shared.push(std::mem::take(&mut cur));
                    }
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
    }

    // 2. Collect up to 6 worksheets
    let mut sheet_names: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml"))
        .collect();
    sheet_names.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    sheet_names.truncate(6);

    let mut blocks = Vec::new();
    for (idx, sname) in sheet_names.iter().enumerate() {
        let Ok(mut f) = zip.by_name(sname) else { continue };
        let mut xml = String::new();
        let _ = f.read_to_string(&mut xml);
        let mut reader = Reader::from_str(&xml);
        let mut table: Vec<Vec<String>> = Vec::new();
        let mut row: Vec<String> = Vec::new();
        let mut cell_type = String::new();
        let mut in_v = false;
        let mut val_buf = String::new();

        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                    b"row" => row.clear(),
                    b"c" => {
                        cell_type.clear();
                        val_buf.clear();
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == b"t" {
                                cell_type = String::from_utf8_lossy(&attr.value).into_owned();
                            }
                        }
                    }
                    b"v" | b"t" => in_v = true,
                    _ => {}
                },
                Ok(Event::Text(e)) if in_v => {
                    val_buf.push_str(&decode_xml_text(e.as_ref()));
                }
                Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                    b"v" | b"t" => in_v = false,
                    b"c" => {
                        if row.len() < 14 {
                            let resolved = if cell_type == "s" {
                                val_buf
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| shared.get(i))
                                    .cloned()
                                    .unwrap_or_default()
                            } else {
                                val_buf.trim().to_string()
                            };
                            row.push(resolved);
                        }
                    }
                    b"row" => {
                        if row.iter().any(|c| !c.is_empty()) && table.len() < 80 {
                            table.push(std::mem::take(&mut row));
                        }
                    }
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        if !table.is_empty() {
            blocks.push(OfficeBlock::Heading(format!("工作表 {}", idx + 1)));
            blocks.push(OfficeBlock::Table(table));
        }
    }

    RichPreview::Office {
        blocks,
        notice: String::new(),
    }
}

fn parse_pptx_blocks<R: Read + std::io::Seek>(zip: &mut ZipArchive<R>) -> RichPreview {
    let mut slides: Vec<String> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|n| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"))
        .collect();
    slides.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    slides.truncate(30);

    let mut blocks = Vec::new();
    for (idx, sname) in slides.iter().enumerate() {
        let Ok(mut f) = zip.by_name(sname) else { continue };
        let mut xml = String::new();
        let _ = f.read_to_string(&mut xml);
        let mut reader = Reader::from_str(&xml);
        let mut in_t = false;
        let mut lines = Vec::new();
        let mut cur = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let qn = e.name();
                    let n = local_name(qn.as_ref());
                    if n == b"t" {
                        in_t = true;
                    } else if n == b"p" {
                        cur.clear();
                    }
                }
                Ok(Event::Text(e)) if in_t => {
                    cur.push_str(&decode_xml_text(e.as_ref()));
                }
                Ok(Event::End(e)) => {
                    let qn = e.name();
                    let n = local_name(qn.as_ref());
                    if n == b"t" {
                        in_t = false;
                    } else if n == b"p" {
                        let t = cur.trim().to_string();
                        if !t.is_empty() {
                            lines.push(t);
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        if !lines.is_empty() {
            blocks.push(OfficeBlock::Heading(format!("幻灯片 {}", idx + 1)));
            for l in lines {
                blocks.push(OfficeBlock::Paragraph(format!("• {}", l)));
            }
        }
    }

    RichPreview::Office {
        blocks,
        notice: String::new(),
    }
}

fn collect_xml_text_elements(xml: &str, out: &mut String, max_chars: usize) {
    let mut reader = Reader::from_str(xml);
    let mut in_t = false;
    let mut cur_line = String::new();
    let mut total_chars = out.chars().count();
    loop {
        if total_chars >= max_chars {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qn = e.name();
                if local_name(qn.as_ref()) == b"t" {
                    in_t = true;
                }
            }
            Ok(Event::Text(e)) if in_t => {
                cur_line.push_str(&decode_xml_text(e.as_ref()));
            }
            Ok(Event::CData(e)) if in_t => {
                cur_line.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(e)) => {
                let qn = e.name();
                let n = local_name(qn.as_ref());
                if n == b"t" {
                    in_t = false;
                } else if n == b"p" || n == b"tr" || n == b"si" {
                    let trimmed = cur_line.trim();
                    if !trimmed.is_empty() {
                        total_chars += trimmed.chars().count() + 1;
                        out.push_str(trimmed);
                        out.push('\n');
                    }
                    cur_line.clear();
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let tail = cur_line.trim();
    if !tail.is_empty() && total_chars < max_chars {
        out.push_str(tail);
        out.push('\n');
    }
}

fn read_zip_xml_decoded<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    entry_name: &str,
    max_bytes: u64,
) -> Option<String> {
    let mut f = zip.by_name(entry_name).ok()?;
    let mut raw = Vec::new();
    let _ = f.by_ref().take(max_bytes).read_to_end(&mut raw);
    if raw.is_empty() {
        return None;
    }
    Some(decode_text_bytes(&raw))
}

fn extract_ooxml_text_from_zip<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    _ext: &str,
    max_chars: usize,
) -> Option<String> {
    let all_names: Vec<(String, String)> = (0..zip.len())
        .filter_map(|i| {
            zip.by_index_raw(i).ok().map(|f| {
                let raw = f.name().to_string();
                let norm = raw.replace('\\', "/").to_ascii_lowercase();
                (raw, norm)
            })
        })
        .collect();

    let mut out = String::new();

    // Detect internal OOXML folders case-insensitively (works even if .doc/.wps or WPS vs MS Office casing differs)
    let has_word = all_names.iter().any(|(_, n)| n.starts_with("word/"));
    let has_xl = all_names.iter().any(|(_, n)| n.starts_with("xl/"));
    let has_ppt = all_names.iter().any(|(_, n)| n.starts_with("ppt/"));

    if has_word {
        let mut word_parts: Vec<(&str, u8)> = all_names
            .iter()
            .filter_map(|(raw, norm)| {
                if !norm.starts_with("word/") || !norm.ends_with(".xml") {
                    return None;
                }
                if norm.contains("/_rels/")
                    || norm == "word/styles.xml"
                    || norm == "word/fonttable.xml"
                    || norm == "word/numbering.xml"
                    || norm == "word/settings.xml"
                    || norm == "word/websettings.xml"
                    || norm.starts_with("word/theme/")
                {
                    return None;
                }
                let prio = if norm == "word/document.xml" { 0 } else { 1 };
                Some((raw.as_str(), prio))
            })
            .collect();
        word_parts.sort_by_key(|(_, prio)| *prio);
        for (raw, _) in word_parts {
            if out.chars().count() >= max_chars {
                break;
            }
            if let Some(xml) = read_zip_xml_decoded(zip, raw, 8 * 1024 * 1024) {
                collect_xml_text_elements(&xml, &mut out, max_chars);
            }
        }
    }

    if has_xl && out.chars().count() < max_chars {
        let mut got_shared = false;
        for (raw, norm) in &all_names {
            if norm == "xl/sharedstrings.xml" {
                if let Some(xml) = read_zip_xml_decoded(zip, raw, 8 * 1024 * 1024) {
                    let before = out.len();
                    collect_xml_text_elements(&xml, &mut out, max_chars);
                    if out.len() > before {
                        got_shared = true;
                    }
                }
            }
        }
        // Only scan sheet XMLs when sharedStrings was absent/empty (inline strings); always check drawings
        let mut xl_parts: Vec<&str> = all_names
            .iter()
            .filter_map(|(raw, norm)| {
                let is_draw = norm.starts_with("xl/drawings/drawing") && norm.ends_with(".xml");
                let is_sheet = !got_shared && norm.starts_with("xl/worksheets/sheet") && norm.ends_with(".xml");
                if is_draw || is_sheet {
                    Some(raw.as_str())
                } else {
                    None
                }
            })
            .collect();
        xl_parts.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        for raw in xl_parts.into_iter().take(8) {
            if out.chars().count() >= max_chars {
                break;
            }
            if let Some(xml) = read_zip_xml_decoded(zip, raw, 2 * 1024 * 1024) {
                collect_xml_text_elements(&xml, &mut out, max_chars);
            }
        }
    }

    if has_ppt && out.chars().count() < max_chars {
        let mut slides: Vec<&str> = all_names
            .iter()
            .filter_map(|(raw, norm)| {
                if (norm.starts_with("ppt/slides/slide") || norm.starts_with("ppt/notesslides/"))
                    && norm.ends_with(".xml")
                {
                    Some(raw.as_str())
                } else {
                    None
                }
            })
            .collect();
        slides.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        for raw in slides.into_iter().take(80) {
            if out.chars().count() >= max_chars {
                break;
            }
            if let Some(xml) = read_zip_xml_decoded(zip, raw, 2 * 1024 * 1024) {
                collect_xml_text_elements(&xml, &mut out, max_chars);
            }
        }
    }

    // Fallback for custom XML/WPS zip packages that store text outside standard word/xl/ppt paths
    if out.trim().is_empty() {
        for (raw, norm) in &all_names {
            if norm.ends_with(".xml") && !norm.contains("_rels") && !norm.contains("content_types") {
                if let Some(xml) = read_zip_xml_decoded(zip, raw, 2 * 1024 * 1024) {
                    collect_xml_text_elements(&xml, &mut out, max_chars);
                }
            }
        }
    }

    if out.trim().is_empty() {
        None
    } else if out.chars().count() > max_chars {
        Some(out.chars().take(max_chars).collect())
    } else {
        Some(out)
    }
}

/// Extracts UTF-16LE + compressed ANSI/GBK Chinese text runs from OLE2 (.doc/.xls/.ppt) binaries
fn extract_ole2_text(bytes: &[u8], max_chars: usize) -> String {
    let mut out = String::new();
    let mut out_chars = 0usize;
    let mut i = 0usize;
    let mut run = String::new();
    let mut run_has_han = false;
    while i + 1 < bytes.len() && out_chars < max_chars {
        let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        let is_han = (0x4E00..=0x9FFF).contains(&u)
            || (0x3400..=0x4DBF).contains(&u)
            || (0x3000..=0x303F).contains(&u)
            || (0xFF00..=0xFFEF).contains(&u);
        let is_ascii_print = (0x20..=0x7E).contains(&u) || u == 0x09;
        if is_han || is_ascii_print {
            if let Some(ch) = char::from_u32(u as u32) {
                if is_han {
                    run_has_han = true;
                }
                run.push(ch);
            }
            i += 2;
        } else {
            let rlen = run.chars().count();
            if (run_has_han && rlen >= 2) || rlen >= 6 {
                let trim = run.trim();
                if !trim.is_empty()
                    && !matches!(
                        trim,
                        "Root Entry"
                            | "WordDocument"
                            | "SummaryInformation"
                            | "DocumentSummaryInformation"
                            | "Microsoft Word"
                    )
                {
                    out.push_str(trim);
                    out.push('\n');
                    out_chars += rlen + 1;
                }
            }
            run.clear();
            run_has_han = false;
            i += 2;
        }
    }
    if !run.is_empty() && out_chars < max_chars {
        let rlen = run.chars().count();
        if (run_has_han && rlen >= 2) || rlen >= 6 {
            out.push_str(run.trim());
            out.push('\n');
            out_chars += rlen + 1;
        }
    }

    // Also scan compressed ANSI/GBK double-byte Chinese runs (used by legacy Word/Excel/WPS streams)
    let mut j = 0usize;
    let mut gbk_bytes: Vec<u8> = Vec::new();
    let mut gbk_han_pairs = 0usize;
    while j < bytes.len() && out_chars < max_chars {
        let b1 = bytes[j];
        if (0x81..=0xFE).contains(&b1) && j + 1 < bytes.len() {
            let b2 = bytes[j + 1];
            if (0x40..=0xFE).contains(&b2) && b2 != 0x7F {
                gbk_bytes.push(b1);
                gbk_bytes.push(b2);
                gbk_han_pairs += 1;
                j += 2;
                continue;
            }
        }
        if gbk_han_pairs >= 2 {
            let (cow, _, had_err) = encoding_rs::GB18030.decode(&gbk_bytes);
            if !had_err && cow.chars().any(|c| (0x4E00..=0x9FFF).contains(&(c as u32))) {
                let s = cow.trim();
                if !s.is_empty() {
                    out.push_str(s);
                    out.push('\n');
                    out_chars += s.chars().count() + 1;
                }
            }
        }
        gbk_bytes.clear();
        gbk_han_pairs = 0;
        j += 1;
    }

    out.chars().take(max_chars).collect()
}

/// Decodes RTF plain text including \uN Unicode and \'xx GBK/GB18030 hex escapes
fn extract_rtf_text(bytes: &[u8], max_chars: usize) -> String {
    let mut out = String::new();
    let mut out_chars = 0usize;
    let mut hex_buf: Vec<u8> = Vec::new();
    let mut skip_chars = 0usize;
    let mut i = 0usize;

    let flush_hex = |hb: &mut Vec<u8>, dst: &mut String, cnt: &mut usize| {
        if !hb.is_empty() {
            let (cow, _, _) = encoding_rs::GB18030.decode(hb);
            *cnt += cow.chars().count();
            dst.push_str(&cow);
            hb.clear();
        }
    };

    while i < bytes.len() && out_chars < max_chars {
        let b = bytes[i];
        if b == b'{' || b == b'}' {
            flush_hex(&mut hex_buf, &mut out, &mut out_chars);
            i += 1;
        } else if b == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if next == b'\'' && i + 3 < bytes.len() {
                if let (Some(h), Some(l)) = (hex_nibble(bytes[i + 2]), hex_nibble(bytes[i + 3])) {
                    if skip_chars > 0 {
                        skip_chars -= 1;
                    } else {
                        hex_buf.push((h << 4) | l);
                    }
                    i += 4;
                    continue;
                }
            }
            flush_hex(&mut hex_buf, &mut out, &mut out_chars);
            if next == b'u' && i + 2 < bytes.len() && (bytes[i + 2] == b'-' || bytes[i + 2].is_ascii_digit()) {
                let mut k = i + 2;
                if bytes[k] == b'-' {
                    k += 1;
                }
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if let Ok(num) = std::str::from_utf8(&bytes[i + 2..k]).unwrap_or("").parse::<i32>() {
                    let u16_val = if num < 0 { (num + 65536) as u16 } else { num as u16 };
                    if let Some(ch) = char::from_u32(u16_val as u32) {
                        out.push(ch);
                        out_chars += 1;
                    }
                    skip_chars = 1;
                }
                if k < bytes.len() && bytes[k] == b' ' {
                    k += 1;
                }
                i = k;
            } else if matches!(next, b'\\' | b'{' | b'}') {
                out.push(next as char);
                out_chars += 1;
                i += 2;
            } else {
                let mut k = i + 1;
                while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                    k += 1;
                }
                let word = &bytes[i + 1..k];
                if word == b"par" || word == b"line" || word == b"row" {
                    out.push('\n');
                    out_chars += 1;
                } else if word == b"tab" {
                    out.push('\t');
                    out_chars += 1;
                }
                if k < bytes.len() && (bytes[k] == b'-' || bytes[k].is_ascii_digit()) {
                    if bytes[k] == b'-' {
                        k += 1;
                    }
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                }
                if k < bytes.len() && bytes[k] == b' ' {
                    k += 1;
                }
                i = k;
            }
        } else if b == b'\r' || b == b'\n' {
            i += 1;
        } else {
            flush_hex(&mut hex_buf, &mut out, &mut out_chars);
            if skip_chars > 0 {
                skip_chars -= 1;
            } else if b >= 0x20 {
                out.push(b as char);
                out_chars += 1;
            }
            i += 1;
        }
    }
    flush_hex(&mut hex_buf, &mut out, &mut out_chars);
    out.chars().take(max_chars).collect()
}

fn build_pdf_preview(path: &Path, page_index: u32) -> RichPreview {
    let full = path.to_string_lossy().replace('/', "\\");
    let res: anyhow::Result<RichPreview> = (|| {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(&full))?.get()?;
        let doc = PdfDocument::LoadFromFileAsync(&file)?.get()?;
        let page_count = doc.PageCount()?;
        if page_count == 0 {
            return Ok(RichPreview::Message("PDF 没有页面".to_string()));
        }
        let idx = page_index.min(page_count - 1);
        let page = doc.GetPage(idx)?;
        let stream = InMemoryRandomAccessStream::new()?;
        let opts = PdfPageRenderOptions::new()?;
        opts.SetDestinationWidth(760)?;
        page.RenderWithOptionsToStreamAsync(&stream, &opts)?.get()?;

        let size = stream.Size()? as usize;
        stream.Seek(0)?;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size as u32)?.get()?;
        let mut png_bytes = vec![0u8; size];
        reader.ReadBytes(&mut png_bytes)?;

        let img = image::load_from_memory(&png_bytes)?.to_rgba8();
        let (w, h) = img.dimensions();
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for px in img.pixels() {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(255);
        }
        Ok(RichPreview::Pdf {
            page_index: idx,
            page_count,
            width: w,
            height: h,
            bgra,
        })
    })();
    res.unwrap_or_else(|e| RichPreview::Message(format!("PDF 渲染失败：{}\n按 Enter 用默认程序打开", e)))
}

fn local_name(full: &[u8]) -> &[u8] {
    if let Some(pos) = full.iter().rposition(|&b| b == b':') {
        &full[pos + 1..]
    } else {
        full
    }
}

fn decode_xml_text(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    if !s.contains('&') {
        return s.into_owned();
    }
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

// =========================================================================
// Lightweight Zero-Dependency PDF Text & CMap Extractor (UTF-8 / UTF-16BE / Chinese)
// =========================================================================

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_bytes(hex: &[u8]) -> Vec<u8> {
    let mut clean = Vec::with_capacity(hex.len());
    for &b in hex {
        if hex_nibble(b).is_some() {
            clean.push(b);
        }
    }
    if clean.len() % 2 == 1 {
        clean.push(b'0');
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for c in clean.chunks_exact(2) {
        if let (Some(hi), Some(lo)) = (hex_nibble(c[0]), hex_nibble(c[1])) {
            out.push((hi << 4) | lo);
        }
    }
    out
}

fn decode_utf16be_hex(hex: &[u8]) -> String {
    let raw = parse_hex_bytes(hex);
    if raw.len() >= 2 && raw.len() % 2 == 0 {
        let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else if raw.len() == 1 {
        (raw[0] as char).to_string()
    } else {
        String::new()
    }
}

fn read_angle_hex_tokens(s: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'<' && i + 1 < s.len() && s[i + 1] != b'<' {
            if let Some(rel) = s[i + 1..].iter().position(|&b| b == b'>') {
                out.push(s[i + 1..i + 1 + rel].to_vec());
                i = i + 2 + rel;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn parse_tounicode_cmap(data: &[u8], c1: &mut HashMap<u8, String>, c2: &mut HashMap<u16, String>) {
    // Parse beginbfchar ... endbfchar and beginbfrange ... endbfrange
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&data[pos..], b"beginbfchar") {
        let start = pos + rel + b"beginbfchar".len();
        let Some(end_rel) = find_subslice(&data[start..], b"endbfchar") else { break };
        let toks = read_angle_hex_tokens(&data[start..start + end_rel]);
        for pair in toks.chunks_exact(2) {
            let src = parse_hex_bytes(&pair[0]);
            let dst = decode_utf16be_hex(&pair[1]);
            if !dst.is_empty() {
                if src.len() == 1 {
                    c1.entry(src[0]).or_insert(dst);
                } else if src.len() == 2 {
                    c2.entry(u16::from_be_bytes([src[0], src[1]])).or_insert(dst);
                }
            }
        }
        pos = start + end_rel + b"endbfchar".len();
    }

    pos = 0;
    while let Some(rel) = find_subslice(&data[pos..], b"beginbfrange") {
        let start = pos + rel + b"beginbfrange".len();
        let Some(end_rel) = find_subslice(&data[start..], b"endbfrange") else { break };
        let sec = &data[start..start + end_rel];
        let mut p = 0usize;
        while p < sec.len() {
            let Some(s1) = sec[p..].iter().position(|&b| b == b'<') else { break };
            let p1 = p + s1 + 1;
            let Some(e1) = sec[p1..].iter().position(|&b| b == b'>') else { break };
            let src_lo = parse_hex_bytes(&sec[p1..p1 + e1]);
            p = p1 + e1 + 1;

            let Some(s2) = sec[p..].iter().position(|&b| b == b'<') else { break };
            let p2 = p + s2 + 1;
            let Some(e2) = sec[p2..].iter().position(|&b| b == b'>') else { break };
            let src_hi = parse_hex_bytes(&sec[p2..p2 + e2]);
            p = p2 + e2 + 1;

            while p < sec.len() && sec[p].is_ascii_whitespace() {
                p += 1;
            }
            if p >= sec.len() {
                break;
            }
            if sec[p] == b'[' {
                if let Some(arr_end) = sec[p + 1..].iter().position(|&b| b == b']') {
                    let arr_toks = read_angle_hex_tokens(&sec[p + 1..p + 1 + arr_end]);
                    if src_lo.len() == 2 && src_hi.len() == 2 {
                        let lo = u16::from_be_bytes([src_lo[0], src_lo[1]]);
                        let hi = u16::from_be_bytes([src_hi[0], src_hi[1]]);
                        for (off, tok) in arr_toks.into_iter().enumerate() {
                            let code = lo.saturating_add(off as u16);
                            if code > hi {
                                break;
                            }
                            let dst = decode_utf16be_hex(&tok);
                            if !dst.is_empty() {
                                c2.entry(code).or_insert(dst);
                            }
                        }
                    }
                    p = p + 2 + arr_end;
                } else {
                    break;
                }
            } else if sec[p] == b'<' {
                if let Some(ed) = sec[p + 1..].iter().position(|&b| b == b'>') {
                    let dst_raw = parse_hex_bytes(&sec[p + 1..p + 1 + ed]);
                    if src_lo.len() == 2 && src_hi.len() == 2 && dst_raw.len() == 2 {
                        let lo = u16::from_be_bytes([src_lo[0], src_lo[1]]);
                        let hi = u16::from_be_bytes([src_hi[0], src_hi[1]]);
                        let mut u = u16::from_be_bytes([dst_raw[0], dst_raw[1]]);
                        for code in lo..=hi.min(lo.saturating_add(4096)) {
                            if let Some(ch) = char::from_u32(u as u32) {
                                c2.entry(code).or_insert_with(|| ch.to_string());
                            }
                            u = u.saturating_add(1);
                        }
                    } else if src_lo.len() == 1 && src_hi.len() == 1 && dst_raw.len() == 2 {
                        let mut u = u16::from_be_bytes([dst_raw[0], dst_raw[1]]);
                        for code in src_lo[0]..=src_hi[0] {
                            if let Some(ch) = char::from_u32(u as u32) {
                                c1.entry(code).or_insert_with(|| ch.to_string());
                            }
                            u = u.saturating_add(1);
                        }
                    }
                    p = p + 2 + ed;
                } else {
                    break;
                }
            } else {
                p += 1;
            }
        }
        pos = start + end_rel + b"endbfrange".len();
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_pdf_literal(raw: &[u8]) -> String {
    let mut buf = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() {
            i += 1;
            match raw[i] {
                b'n' => buf.push(b'\n'),
                b'r' => buf.push(b'\r'),
                b't' => buf.push(b'\t'),
                b'b' => buf.push(0x08),
                b'f' => buf.push(0x0C),
                b'(' | b')' | b'\\' => buf.push(raw[i]),
                b'0'..=b'7' => {
                    let mut val = (raw[i] - b'0') as u8;
                    for _ in 0..2 {
                        if i + 1 < raw.len() && (b'0'..=b'7').contains(&raw[i + 1]) {
                            i += 1;
                            val = val.wrapping_mul(8).wrapping_add(raw[i] - b'0');
                        } else {
                            break;
                        }
                    }
                    buf.push(val);
                }
                b'\r' => {
                    if i + 1 < raw.len() && raw[i + 1] == b'\n' {
                        i += 1;
                    }
                }
                b'\n' => {}
                other => buf.push(other),
            }
        } else {
            buf.push(raw[i]);
        }
        i += 1;
    }
    if buf.starts_with(&[0xFE, 0xFF]) && buf.len() >= 4 {
        let units: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn decode_pdf_hex_string(hex: &[u8], c1: &HashMap<u8, String>, c2: &HashMap<u16, String>) -> String {
    let raw = parse_hex_bytes(hex);
    if raw.is_empty() {
        return String::new();
    }
    if raw.starts_with(&[0xFE, 0xFF]) && raw.len() >= 4 {
        let units: Vec<u16> = raw[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if !c2.is_empty() && raw.len() % 2 == 0 {
        let mut out = String::new();
        let mut matched = 0usize;
        for c in raw.chunks_exact(2) {
            let k = u16::from_be_bytes([c[0], c[1]]);
            if let Some(s) = c2.get(&k) {
                out.push_str(s);
                matched += 1;
            }
        }
        if matched > 0 {
            return out;
        }
    }
    if !c1.is_empty() {
        let mut out = String::new();
        let mut matched = 0usize;
        for &b in &raw {
            if let Some(s) = c1.get(&b) {
                out.push_str(s);
                matched += 1;
            }
        }
        if matched > 0 {
            return out;
        }
    }
    if raw.iter().all(|&b| b == b'\t' || b == b'\n' || b == b'\r' || (0x20..=0x7E).contains(&b)) {
        return String::from_utf8_lossy(&raw).into_owned();
    }
    String::new()
}

type CMapPair = (HashMap<u8, String>, HashMap<u16, String>);

fn parse_pdf_obj_id_before(prefix: &[u8]) -> Option<u32> {
    // Look backwards for "<num> 0 obj" (lossy because previous stream may contain binary bytes)
    let s = String::from_utf8_lossy(prefix);
    let idx = s.rfind(" obj")?;
    let before = s[..idx].trim_end();
    let mut parts = before.split_whitespace().rev();
    let _gen = parts.next()?;
    let obj_str = parts.next()?;
    obj_str.parse::<u32>().ok()
}

fn parse_pdf_font_cmap_links(bytes: &[u8]) -> HashMap<String, u32> {
    // Associate "/F1 12 0 R" and "12 0 obj ... /ToUnicode 5 0 R" -> font name "F1" => cmap obj 5
    let mut obj_to_cmap: HashMap<u32, u32> = HashMap::new();
    let mut font_aliases: Vec<(String, u32)> = Vec::new();
    let mut pos = 0usize;
    let mut scanned = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], b" obj") {
        scanned += 1;
        if scanned > 4000 {
            break;
        }
        let obj_pos = pos + rel;
        let head = &bytes[obj_pos.saturating_sub(24)..obj_pos + 4];
        if let Some(obj_id) = parse_pdf_obj_id_before(head) {
            let win = &bytes[obj_pos..bytes.len().min(obj_pos + 2048)];
            let end_rel = find_subslice(win, b"endobj")
                .or_else(|| find_subslice(win, b"stream"))
                .unwrap_or(win.len());
            let body = &win[..end_rel];
            if let Some(tu) = find_subslice(body, b"/ToUnicode") {
                let after = String::from_utf8_lossy(&body[tu + 10..body.len().min(tu + 40)]);
                if let Some(cid) = after.split_whitespace().next().and_then(|s| s.parse::<u32>().ok()) {
                    obj_to_cmap.insert(obj_id, cid);
                }
            }
            if find_subslice(body, b"/Font").is_some() || find_subslice(body, b" R").is_some() {
                let txt = String::from_utf8_lossy(body);
                let toks: Vec<&str> = txt
                    .split(|c: char| c.is_ascii_whitespace() || c == '<' || c == '>' || c == '[' || c == ']')
                    .filter(|t| !t.is_empty())
                    .collect();
                for w in toks.windows(4) {
                    if let Some(fname) = w[0].strip_prefix('/') {
                        if w[3] == "R" {
                            if let Ok(fid) = w[1].parse::<u32>() {
                                font_aliases.push((fname.to_string(), fid));
                            }
                        }
                    }
                }
            }
        }
        pos = obj_pos + 4;
    }
    let mut map = HashMap::new();
    for (fname, fid) in font_aliases {
        if let Some(&cid) = obj_to_cmap.get(&fid) {
            map.insert(fname, cid);
        }
    }
    map
}

fn extract_bt_text(
    data: &[u8],
    font_cmaps: &HashMap<String, u32>,
    cmaps_by_obj: &HashMap<u32, CMapPair>,
    fallback_c1: &HashMap<u8, String>,
    fallback_c2: &HashMap<u16, String>,
    out: &mut String,
    max_chars: usize,
) {
    let mut i = 0usize;
    let mut cur_chars = out.chars().count();
    let mut active_cmap: Option<u32> = None;
    let mut last_name = String::new();
    let mut bad_delims = 0usize;
    while i < data.len() && cur_chars < max_chars {
        if data[i] == b'/' {
            let mut k = i + 1;
            while k < data.len() && !data[k].is_ascii_whitespace() && !matches!(data[k], b'/' | b'<' | b'>' | b'(' | b')' | b'[' | b']') {
                k += 1;
            }
            if k > i + 1 {
                if let Ok(n) = std::str::from_utf8(&data[i + 1..k]) {
                    last_name = n.to_string();
                }
            }
            i = k;
            continue;
        } else if data[i] == b'T' && i + 1 < data.len() && data[i + 1] == b'f' {
            if !last_name.is_empty() {
                active_cmap = font_cmaps.get(&last_name).copied();
            }
            i += 2;
            continue;
        } else if data[i] == b'(' {
            let mut j = i + 1;
            let max_j = (i + 4096).min(data.len());
            let mut depth = 1usize;
            while j < max_j && depth > 0 {
                if data[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if data[j] == b'(' {
                    depth += 1;
                } else if data[j] == b')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if depth == 0 && j < data.len() {
                let s = decode_pdf_literal(&data[i + 1..j]);
                if !s.is_empty() {
                    cur_chars += s.chars().count();
                    out.push_str(&s);
                }
                i = j + 1;
                continue;
            } else {
                bad_delims += 1;
                if bad_delims >= 4 {
                    break;
                }
                i = max_j;
                continue;
            }
        } else if data[i] == b'<' && i + 1 < data.len() && data[i + 1] != b'<' {
            let max_e = (i + 4096).min(data.len());
            if let Some(rel) = data[i + 1..max_e].iter().position(|&b| b == b'>') {
                let end = i + 1 + rel;
                let (c1, c2) = active_cmap
                    .and_then(|cid| cmaps_by_obj.get(&cid))
                    .map(|(a, b)| (a, b))
                    .unwrap_or((fallback_c1, fallback_c2));
                let mut s = decode_pdf_hex_string(&data[i + 1..end], c1, c2);
                if s.is_empty() && active_cmap.is_some() {
                    s = decode_pdf_hex_string(&data[i + 1..end], fallback_c1, fallback_c2);
                }
                if !s.is_empty() {
                    cur_chars += s.chars().count();
                    out.push_str(&s);
                }
                i = end + 1;
                continue;
            } else {
                bad_delims += 1;
                if bad_delims >= 4 {
                    break;
                }
                i = max_e;
                continue;
            }
        } else if data[i] == b'T' && i + 1 < data.len() {
            match data[i + 1] {
                b'd' | b'D' | b'*' | b'm' => {
                    if !out.ends_with('\n') && !out.is_empty() {
                        out.push('\n');
                        cur_chars += 1;
                    }
                }
                _ => {}
            }
        } else if data[i] == b'E' && i + 1 < data.len() && data[i + 1] == b'T' {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
                cur_chars += 1;
            }
        }
        i += 1;
    }
}

fn is_pdf_non_text_stream(dict_slice: &[u8]) -> bool {
    const SKIP_MARKERS: &[&[u8]] = &[
        b"/Image",
        b"/ImageMask",
        b"/DCTDecode",
        b"/JPXDecode",
        b"/JBIG2Decode",
        b"/CCITTFaxDecode",
        b"/Length1",
        b"/FontFile",
        b"/ICCProfile",
        b"/Metadata",
        b"/Subtype/XML",
        b"/Subtype /XML",
    ];
    SKIP_MARKERS.iter().any(|m| find_subslice(dict_slice, m).is_some())
}

pub fn extract_pdf_text(bytes: &[u8], max_chars: usize) -> String {
    let font_cmaps = parse_pdf_font_cmap_links(bytes);
    let mut streams: Vec<(Option<u32>, Vec<u8>)> = Vec::new();
    let mut total_decomp_bytes = 0usize;
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], b"stream") {
        if streams.len() >= 80 || total_decomp_bytes >= 4 * 1024 * 1024 {
            break;
        }
        let stream_pos = pos + rel;
        let mut s_start = stream_pos + b"stream".len();
        if s_start < bytes.len() && bytes[s_start] == b'\r' {
            s_start += 1;
        }
        if s_start < bytes.len() && bytes[s_start] == b'\n' {
            s_start += 1;
        } else if bytes[stream_pos + b"stream".len()..s_start].is_empty() {
            pos = s_start;
            continue;
        }
        let Some(end_rel) = find_subslice(&bytes[s_start..], b"endstream") else {
            break;
        };
        let raw_stream = &bytes[s_start..s_start + end_rel];
        let dict_slice = &bytes[stream_pos.saturating_sub(512)..stream_pos];
        pos = s_start + end_rel + b"endstream".len();

        // Skip embedded images, embedded TTF/CFF font files, and XMP metadata streams
        if raw_stream.len() > 2 * 1024 * 1024 || is_pdf_non_text_stream(dict_slice) {
            continue;
        }
        let obj_id = parse_pdf_obj_id_before(dict_slice);
        let maybe_flate = find_subslice(dict_slice, b"FlateDecode").is_some()
            || raw_stream.first().copied() == Some(0x78);
        if maybe_flate {
            let mut dec = ZlibDecoder::new(raw_stream);
            let mut out = Vec::new();
            if dec.by_ref().take(512 * 1024).read_to_end(&mut out).is_ok() && !out.is_empty() {
                total_decomp_bytes += out.len();
                streams.push((obj_id, out));
            }
        } else if (find_subslice(raw_stream, b"BT").is_some()
            && (find_subslice(raw_stream, b"Tj").is_some()
                || find_subslice(raw_stream, b"TJ").is_some()))
            || find_subslice(raw_stream, b"beginbfchar").is_some()
            || find_subslice(raw_stream, b"beginbfrange").is_some()
        {
            total_decomp_bytes += raw_stream.len();
            streams.push((obj_id, raw_stream.to_vec()));
        }
    }

    let mut fallback_c1: HashMap<u8, String> = HashMap::new();
    let mut fallback_c2: HashMap<u16, String> = HashMap::new();
    let mut cmaps_by_obj: HashMap<u32, CMapPair> = HashMap::new();
    for (oid, st) in &streams {
        if find_subslice(st, b"beginbfchar").is_some() || find_subslice(st, b"beginbfrange").is_some() {
            parse_tounicode_cmap(st, &mut fallback_c1, &mut fallback_c2);
            if let Some(id) = oid {
                let mut local_c1 = HashMap::new();
                let mut local_c2 = HashMap::new();
                parse_tounicode_cmap(st, &mut local_c1, &mut local_c2);
                cmaps_by_obj.insert(*id, (local_c1, local_c2));
            }
        }
    }

    let mut out = String::new();
    for (_, st) in &streams {
        if out.chars().count() >= max_chars {
            break;
        }
        if find_subslice(st, b"beginbfchar").is_some() || find_subslice(st, b"beginbfrange").is_some() {
            continue;
        }
        if find_subslice(st, b"BT").is_some()
            && (find_subslice(st, b"Tj").is_some() || find_subslice(st, b"TJ").is_some())
        {
            extract_bt_text(st, &font_cmaps, &cmaps_by_obj, &fallback_c1, &fallback_c2, &mut out, max_chars);
        }
    }
    if out.chars().count() > max_chars {
        out.chars().take(max_chars).collect()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn extract_docx_and_pdf_chinese_text() {
        let tmp = std::env::temp_dir().join(format!(
            "do_preview_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&tmp);

        // 1. Real DOCX archive with split Chinese <w:t> runs
        let docx_path = tmp.join("test_cn.docx");
        {
            let f = fs::File::create(&docx_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("word/document.xml", opts).unwrap();
            zw.write_all(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>关于</w:t></w:r><w:r><w:t>年度工作安排的通知</w:t></w:r></w:p>
  </w:body>
</w:document>"#
                    .as_bytes(),
            )
            .unwrap();
            zw.finish().unwrap();
        }
        let doc_txt = extract_text_for_search(&docx_path, MAX_EXTRACT_CHARS).unwrap();
        assert!(doc_txt.contains("关于年度工作安排的通知"), "got: {:?}", doc_txt);

        // 2. Real compressed PDF with ToUnicode CMap for "关于" (<0001><0002> -> U+5173 U+4E8E)
        let mut enc1 = ZlibEncoder::new(Vec::new(), Compression::default());
        enc1.write_all(b"beginbfchar\n<0001> <5173>\n<0002> <4E8E>\nendbfchar\n")
            .unwrap();
        let cmap_stream = enc1.finish().unwrap();

        let mut enc2 = ZlibEncoder::new(Vec::new(), Compression::default());
        enc2.write_all(b"BT /F1 12 Tf [<00010002>] TJ ET\n").unwrap();
        let text_stream = enc2.finish().unwrap();

        let mut pdf_bytes = b"%PDF-1.4\n1 0 obj << /Filter /FlateDecode >>\nstream\n".to_vec();
        pdf_bytes.extend_from_slice(&cmap_stream);
        pdf_bytes.extend_from_slice(b"\nendstream\nendobj\n2 0 obj << /Filter /FlateDecode >>\nstream\n");
        pdf_bytes.extend_from_slice(&text_stream);
        pdf_bytes.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");

        let pdf_path = tmp.join("test_cn.pdf");
        fs::write(&pdf_path, &pdf_bytes).unwrap();
        let pdf_txt = extract_text_for_search(&pdf_path, MAX_EXTRACT_CHARS).unwrap();
        assert!(pdf_txt.contains("关于"), "expected '关于' in PDF text, got {:?}", pdf_txt);

        // 3. Streaming ZIP preview
        let prev = build_archive_preview(&docx_path);
        match prev {
            RichPreview::Archive { total_files, .. } => assert_eq!(total_files, 1),
            other => panic!("expected archive preview, got {:?}", other),
        }

        // 4. WPS-style Word/Document.xml + Excel sharedStrings + RTF + OLE2 GBK + Multi-font PDF
        let wps_docx = tmp.join("wps_style.docx");
        {
            let f = fs::File::create(&wps_docx).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("Word/Header1.xml", opts).unwrap();
            zw.write_all(r#"<w:hdr><w:p><w:r><w:t>页眉购买清单</w:t></w:r></w:p></w:hdr>"#.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let wps_txt = extract_text_for_search(&wps_docx, MAX_EXTRACT_CHARS).unwrap();
        assert!(wps_txt.contains("购买"), "got: {:?}", wps_txt);

        let xlsx_path = tmp.join("budget.xlsx");
        {
            let f = fs::File::create(&xlsx_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("xl/SharedStrings.xml", opts).unwrap();
            zw.write_all(r#"<sst><si><t>设备购买预算表</t></si></sst>"#.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let xl_txt = extract_text_for_search(&xlsx_path, MAX_EXTRACT_CHARS).unwrap();
        assert!(xl_txt.contains("购买"), "got: {:?}", xl_txt);

        let rtf_doc = tmp.join("legacy_notice.doc");
        fs::write(&rtf_doc, br#"{\rtf1\ansi {\fonttbl} \u36141?\u20080?\'b2\'c4\'c1\'cf}"#).unwrap();
        let rtf_txt = extract_text_for_search(&rtf_doc, MAX_EXTRACT_CHARS).unwrap();
        assert!(rtf_txt.contains("购买"), "RTF .doc got: {:?}", rtf_txt);

        // 5. Multi-font PDF where /F1 and /F2 both map <0001> differently
        let mut e_c1 = ZlibEncoder::new(Vec::new(), Compression::default());
        e_c1.write_all(b"beginbfchar\n<0001> <5E9F>\nendbfchar\n").unwrap();
        let cs1 = e_c1.finish().unwrap();
        let mut e_c2 = ZlibEncoder::new(Vec::new(), Compression::default());
        e_c2.write_all(b"beginbfchar\n<0001> <8D2D>\n<0002> <4E70>\nendbfchar\n").unwrap();
        let cs2 = e_c2.finish().unwrap();
        let mut e_pg = ZlibEncoder::new(Vec::new(), Compression::default());
        e_pg.write_all(b"BT /F2 12 Tf <00010002> Tj ET\n").unwrap();
        let pgs = e_pg.finish().unwrap();

        let mut mpdf = Vec::new();
        mpdf.extend_from_slice(b"%PDF-1.5\n1 0 obj << /ToUnicode 10 0 R >> endobj\n2 0 obj << /ToUnicode 11 0 R >> endobj\n3 0 obj << /Resources << /Font << /F1 1 0 R /F2 2 0 R >> >> >> endobj\n");
        mpdf.extend_from_slice(b"10 0 obj << /Filter /FlateDecode >> stream\n");
        mpdf.extend_from_slice(&cs1);
        mpdf.extend_from_slice(b"\nendstream endobj\n11 0 obj << /Filter /FlateDecode >> stream\n");
        mpdf.extend_from_slice(&cs2);
        mpdf.extend_from_slice(b"\nendstream endobj\n12 0 obj << /Filter /FlateDecode >> stream\n");
        mpdf.extend_from_slice(&pgs);
        mpdf.extend_from_slice(b"\nendstream endobj\n%%EOF\n");
        let mpdf_path = tmp.join("multifont.pdf");
        fs::write(&mpdf_path, &mpdf).unwrap();
        let mpdf_txt = extract_text_for_search(&mpdf_path, MAX_EXTRACT_CHARS).unwrap();
        assert!(mpdf_txt.contains("购买"), "Multi-font PDF got: {:?}", mpdf_txt);

        // 6. Pathological PDF with huge embedded image stream + unclosed '(' / '<' must finish fast (< 500ms)
        let mut fake_img = vec![b'('; 300_000];
        fake_img.splice(0..6, *b"BT Tj ");
        let mut e_img = ZlibEncoder::new(Vec::new(), Compression::fast());
        e_img.write_all(&fake_img).unwrap();
        let img_z = e_img.finish().unwrap();
        let mut bad_pdf = b"%PDF-1.7\n1 0 obj << /Subtype /Image /Filter /FlateDecode >>\nstream\n".to_vec();
        bad_pdf.extend_from_slice(&img_z);
        bad_pdf.extend_from_slice(b"\nendstream\nendobj\n2 0 obj << /Filter /FlateDecode >>\nstream\n");
        bad_pdf.extend_from_slice(&img_z);
        bad_pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        let t0 = std::time::Instant::now();
        let _ = extract_pdf_text(&bad_pdf, MAX_EXTRACT_CHARS);
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(500),
            "pathological PDF took {:?}",
            t0.elapsed()
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
