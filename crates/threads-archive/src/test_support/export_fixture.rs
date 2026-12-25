//! Synthetic Data Exports in the two known forms of the list of saved posts.
//!
//! Every value is made up. Only the structure follows what public parsers describe.

use std::io::{Cursor, Write as _};

use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

/// The list of saved posts in an export of the account at Threads.
pub const SAVED: &str = "threads/saved_threads.json";

/// A saved post in the form of a list of labels. `label` names the text in the language of the
/// export.
#[must_use]
pub fn saved_post(code: &str, label: &str, text: &str, saved_at: i64) -> Value {
    let address = format!("https://www.threads.com/t/{code}");
    json!({
        "timestamp": saved_at,
        "media": [],
        "fbid": "1",
        "label_values": [
            {"label": "URL", "value": address, "href": address},
            {"label": label, "value": text},
            {"label": "Title", "value": ""},
            {"title": "Hashtags", "dict": []},
            {"title": "Owner", "dict": [{"title": "", "dict": [
                {"label": "URL", "value": "https://www.threads.com/@author"},
                {"label": "Name", "value": "Synthetic Author"},
                {"label": "Username", "value": "author"},
            ]}]},
        ],
    })
}

/// A saved post in the form of a map of labels.
#[must_use]
pub fn mapped_post(code: &str, label: &str, text: &str, saved_at: i64) -> Value {
    json!({
        "title": "",
        "string_map_data": {
            label: {"value": text, "timestamp": 0},
            "Saved on": {
                "href": format!("https://www.threads.net/t/{code}"), "value": "", "timestamp": saved_at,
            },
        },
    })
}

/// A ZIP file with `entries` in their order.
///
/// # Errors
///
/// Returns the error of the ZIP writer.
pub fn zip(entries: &[(&str, &[u8])]) -> zip::result::ZipResult<Vec<u8>> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(*name, options)?;
        writer.write_all(bytes)?;
    }
    Ok(writer.finish()?.into_inner())
}

/// An export of the account at Threads with `posts` in its list of saved posts.
///
/// # Errors
///
/// Returns the error of the ZIP writer.
pub fn export(posts: &[Value]) -> zip::result::ZipResult<Vec<u8>> {
    zip(&[
        (SAVED, Value::from(posts).to_string().as_bytes()),
        ("threads/media/picture.jpg", b"synthetic"),
    ])
}
