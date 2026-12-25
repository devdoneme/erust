//! RFC 4180 CSV, for Magento_ImportExport.
use larust_http::axum::body::Body;
use larust_http::axum::http::header;
use larust_http::axum::response::{IntoResponse, Response};

/// Quotes a field when needed. Nothing else is changed, so an export can be
/// imported again unaltered.
fn field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Text typed by shoppers, for a file people open in a spreadsheet: there it
/// must not become a formula. Such files are not meant to be imported.
pub fn plain(value: &str) -> String {
    if value.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{value}") } else { value.to_string() }
}

pub fn download(name: &str, text: String) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        (header::CACHE_CONTROL, "no-store".to_string()),
    ];
    (headers, Body::from(text)).into_response()
}

pub fn line<S: AsRef<str>>(fields: &[S]) -> String {
    let mut out = fields.iter().map(|f| field(f.as_ref())).collect::<Vec<_>>().join(",");
    out.push_str("\r\n");
    out
}

/// Records with the line each starts on. Blank lines are skipped.
pub fn parse(text: &str) -> Result<Vec<(usize, Vec<String>)>, String> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut value = String::new();
    // Inside quotes; `closed` is after the closing quote of a field.
    let (mut quoted, mut closed) = (false, false);
    let (mut line, mut start) = (1, 1);
    let mut chars = text.strip_prefix('\u{feff}').unwrap_or(text).chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            line += 1;
        }
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    value.push('"');
                }
                '"' => (quoted, closed) = (false, true),
                _ => value.push(c),
            }
            continue;
        }
        match c {
            '"' if value.is_empty() && !closed => quoted = true,
            ',' => {
                record.push(std::mem::take(&mut value));
                closed = false;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                if !record.is_empty() || !value.is_empty() || closed {
                    record.push(std::mem::take(&mut value));
                    records.push((start, std::mem::take(&mut record)));
                }
                closed = false;
                start = line;
            }
            _ if closed || c == '"' => return Err(format!("Line {line}: unexpected character around a quote.")),
            _ => value.push(c),
        }
    }
    if quoted {
        return Err(format!("Line {start}: a quoted field is not closed."));
    }
    if !record.is_empty() || !value.is_empty() || closed {
        record.push(value);
        records.push((start, record));
    }
    Ok(records)
}
