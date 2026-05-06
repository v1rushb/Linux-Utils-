use std::path::Path;

const PREVIEW_LIMIT: usize = 120;

pub fn normalize_text_preview(text: &str) -> String {
    let collapsed = text
        .split_whitespace()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    if collapsed.is_empty() {
        return "[empty text]".to_string();
    }

    truncate(&collapsed, PREVIEW_LIMIT)
}

pub fn format_uri_preview(data: &[u8]) -> String {
    let raw = String::from_utf8_lossy(data);
    let entries = raw
        .lines()
        .filter(|line| !line.is_empty())
        .filter(|line| !line.starts_with('#'))
        .filter(|line| *line != "copy" && *line != "cut")
        .map(strip_file_prefix)
        .collect::<Vec<_>>();

    if entries.is_empty() {
        return "Clipboard file list".to_string();
    }

    let names = entries
        .iter()
        .take(3)
        .map(|entry| {
            Path::new(entry)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(entry)
                .to_string()
        })
        .collect::<Vec<_>>();

    let suffix = if entries.len() > 3 {
        format!(" +{} more", entries.len() - 3)
    } else {
        String::new()
    };

    format!("{}{}", names.join(", "), suffix)
}

pub fn format_image_preview(target: &str, size_bytes: usize) -> String {
    let label = match target {
        "image/png" => "PNG image",
        "image/jpeg" => "JPEG image",
        "image/webp" => "WEBP image",
        "image/gif" => "GIF image",
        "image/bmp" => "BMP image",
        "image/tiff" => "TIFF image",
        _ => "Image",
    };

    format!("{} ({})", label, human_size(size_bytes))
}

pub fn human_size(size_bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;

    if size_bytes >= MB {
        format!("{:.1} MB", size_bytes as f64 / MB as f64)
    } else if size_bytes >= KB {
        format!("{:.1} KB", size_bytes as f64 / KB as f64)
    } else {
        format!("{} B", size_bytes)
    }
}

fn truncate(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;

    for ch in text.chars() {
        if count == limit {
            out.push_str("...");
            return out;
        }
        out.push(ch);
        count += 1;
    }

    out
}

fn strip_file_prefix(uri: &str) -> &str {
    uri.strip_prefix("file://").unwrap_or(uri)
}
