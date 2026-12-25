//! Reads the list of saved posts out of a Data Export.
//!
//! The archive is hostile input. Nothing is written to disk, and only the entries that are needed
//! are decompressed: an entry is chosen by the end of its name and read into a bounded buffer. The
//! names of the entries lead to no path, so an odd one does no harm.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read as _};
use std::path::Path;

use chrono::{DateTime, Utc};
use ratatoskr_social_contracts::PostText;
use serde::de::{Deserialize, Deserializer, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_json::value::RawValue;
use zip::ZipReadOptions;
use zip::read::Config;
use zip::result::ZipError;
use zip::unstable::read::ZipIterable;

use crate::permalink::{CanonicalizedUrl, Permalink};

/// The folder of Threads. An export of Instagram has it below `your_instagram_activity`.
const FOLDER: &str = "threads";
const SAVED_JSON: &str = "saved_threads.json";
const SAVED_HTML: &str = "saved_threads.html";

/// The most entries of an archive. An export with media has one for each picture.
const MAX_ENTRIES: usize = 100_000;
/// The most lists of saved posts in one archive: one for each container.
const MAX_LISTS: usize = 8;
/// The most bytes of one list after decompression. A record takes 2 to 3 KB.
const MAX_LIST_BYTES: u64 = 64 * 1024 * 1024;
/// The most records of one list.
const MAX_RECORDS: usize = 50_000;
/// The most bytes of one record. A text has at most 65,536 characters.
const MAX_RECORD_BYTES: usize = 1024 * 1024;
/// The most details of one note, and the most notes about files.
const MAX_DETAILS: usize = 16;
const MAX_FILE_NOTES: usize = 64;
const MAX_DETAIL_CHARACTERS: usize = 128;

/// The labels of the text, in the languages that are known. Only `Caption` is proven by an export.
/// The others are its translations, and a label that no export has does no harm.
const TEXT_LABELS: [&str; 4] = ["caption", "text", "подпись", "текст"];

/// One saved post of an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPost {
    /// The code of the post, its identity.
    pub code: String,
    /// The canonical permalink.
    pub permalink: String,
    /// The text, when a known label named it.
    pub text: Option<String>,
    /// When the user saved the post at Threads.
    pub saved_at: Option<DateTime<Utc>>,
}

/// What an import keeps about a record or a file that gave no post, or a post without its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// What happened.
    pub kind: NoteKind,
    /// The code of the post, when it is known.
    pub code: Option<String>,
    /// The names of labels, the codes of a conflict or the name of a file. Never a text.
    pub details: Vec<String>,
}

/// Why a [`Note`] was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NoteKind {
    /// No address in the record leads to a post.
    LinkNotFound,
    /// The addresses of the record lead to several posts, so nobody knows which one was saved.
    AmbiguousLink,
    /// The record is too large to be read.
    RecordTooLarge,
    /// No label of the record is a known name of the text.
    TextLabelUnknown,
    /// The text holds characters that no fact can carry, or is too long.
    TextNotStorable,
    /// A file in the folder of Threads that this parser does not read.
    FileNotRead,
}

/// What an export says about the saved posts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SavedPosts {
    /// Each post once, in the order of the codes.
    pub posts: Vec<SavedPost>,
    /// What gave no post or no text.
    pub notes: Vec<Note>,
}

/// Why an export gave nothing. The user can act on each of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The file is no readable ZIP archive.
    DamagedArchive,
    /// The export has the format HTML.
    HtmlFormat,
    /// The archive holds no list of saved posts.
    NoSavedPosts,
    /// The list of saved posts has an unknown form.
    UnknownForm,
    /// The archive has too many files, or its list of saved posts is too large.
    TooLarge,
    /// The stored archive is gone or differs from what was received.
    ArchiveLost,
}

/// An export could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The export itself is the reason, so another attempt ends the same way.
    #[error("the Data Export was refused: {}", .0.code())]
    Refused(Refusal),
    /// The storage failed.
    #[error("the stored Data Export could not be read")]
    Storage(#[source] std::io::Error),
}

impl Refusal {
    /// The closed code of the refusal.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::DamagedArchive => "damaged_archive",
            Self::HtmlFormat => "html_format",
            Self::NoSavedPosts => "no_saved_posts",
            Self::UnknownForm => "unknown_form",
            Self::TooLarge => "too_large",
            Self::ArchiveLost => "archive_lost",
        }
    }

    /// The message of a stored [`Self::code`].
    pub(super) fn message_of(code: &str) -> &'static str {
        [
            Self::DamagedArchive,
            Self::HtmlFormat,
            Self::NoSavedPosts,
            Self::TooLarge,
            Self::ArchiveLost,
        ]
        .into_iter()
        .find(|refusal| refusal.code() == code)
        .unwrap_or(Self::UnknownForm)
        .message()
    }

    /// What the user has to do.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::DamagedArchive => {
                "The file is not a readable ZIP archive. Download the export again and upload the \
                 file as you got it."
            }
            Self::HtmlFormat => {
                "The export has the format HTML. Request a new export, choose the format JSON, and \
                 upload that file."
            }
            Self::NoSavedPosts => {
                "The file has no list of saved posts. If the export came in several files, upload \
                 the other ones. Otherwise request a new export with the category Saved of Threads \
                 and the format JSON."
            }
            Self::UnknownForm => {
                "The list of saved posts has a form that Ratatoskr cannot read yet. The file is \
                 kept, and you can upload it again after an update of Ratatoskr."
            }
            Self::TooLarge => {
                "The export has too many files or too many saved posts. Request a new export with \
                 only the category Saved of Threads and the format JSON."
            }
            Self::ArchiveLost => "The stored file is damaged or gone. Upload the export again.",
        }
    }
}

impl From<Refusal> for ReadError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// An error of the system belongs to the storage. Everything else comes from the bytes: a wrong
/// checksum, an end that comes too early, or an offset that no file has.
impl From<std::io::Error> for ReadError {
    fn from(error: std::io::Error) -> Self {
        if error.raw_os_error().is_some() && error.kind() != ErrorKind::InvalidInput {
            Self::Storage(error)
        } else {
            Self::Refused(Refusal::DamagedArchive)
        }
    }
}

impl From<ZipError> for ReadError {
    fn from(error: ZipError) -> Self {
        match error {
            ZipError::Io(error) => error.into(),
            _ => Self::Refused(Refusal::DamagedArchive),
        }
    }
}

/// Reads the saved posts of the archive at `path`. This blocks the thread.
///
/// # Errors
///
/// [`ReadError`] when the export gives no list of saved posts, or the storage fails.
pub fn read_saved_posts(path: &Path) -> Result<SavedPosts, ReadError> {
    let mut archive = ZipIterable::try_new(BufReader::new(File::open(path)?), Config::default())?;
    if archive.len() > MAX_ENTRIES {
        return Err(Refusal::TooLarge.into());
    }
    let mut lists = Vec::new();
    let mut files = Vec::new();
    let (mut json, mut html, mut saved_html) = (false, false, false);
    for entry in archive.files()? {
        let entry = entry?;
        let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        json |= has_extension(&name, "json");
        html |= has_extension(&name, "html");
        let Some(file) = file_of_threads(&name) else {
            continue;
        };
        if file == SAVED_JSON {
            lists.push(entry);
        } else if file == SAVED_HTML {
            saved_html = true;
        } else if has_extension(file, "json") && files.len() < MAX_FILE_NOTES {
            files.push(Note {
                kind: NoteKind::FileNotRead,
                code: None,
                details: vec![detail(file)],
            });
        }
    }
    if lists.is_empty() {
        return Err(if saved_html || (html && !json) {
            Refusal::HtmlFormat.into()
        } else {
            Refusal::NoSavedPosts.into()
        });
    }
    if lists.len() > MAX_LISTS {
        return Err(Refusal::TooLarge.into());
    }

    let mut body = BufReader::new(File::open(path)?);
    let mut posts = BTreeMap::new();
    let mut notes = Vec::new();
    for list in lists {
        let mut bytes = Vec::new();
        list.with_reader(&mut body, ZipReadOptions::new())?
            .take(MAX_LIST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_LIST_BYTES {
            return Err(Refusal::TooLarge.into());
        }
        read_list(&bytes, &mut posts, &mut notes)?;
    }
    notes.append(&mut files);
    Ok(SavedPosts {
        posts: posts.into_values().collect(),
        notes,
    })
}

fn has_extension(name: &str, extension: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|known| known.eq_ignore_ascii_case(extension))
}

/// The name of a file that is directly in the folder of Threads.
fn file_of_threads(name: &str) -> Option<&str> {
    let (folder, file) = name.rsplit_once('/')?;
    let folder = folder.rsplit('/').next()?;
    (folder == FOLDER && !file.is_empty()).then_some(file)
}

/// Adds the posts of one list to `posts`, and what gave none to `notes`.
fn read_list(
    bytes: &[u8],
    posts: &mut BTreeMap<String, SavedPost>,
    notes: &mut Vec<Note>,
) -> Result<(), Refusal> {
    let Records(records) = serde_json::from_slice(bytes).map_err(|_| Refusal::UnknownForm)?;
    if records.len() > MAX_RECORDS {
        return Err(Refusal::TooLarge);
    }
    let mut known = records.is_empty();
    for record in records {
        if record.get().len() > MAX_RECORD_BYTES {
            notes.push(Note {
                kind: NoteKind::RecordTooLarge,
                code: None,
                details: Vec::new(),
            });
            continue;
        }
        let record: Value = serde_json::from_str(record.get()).map_err(|_| Refusal::UnknownForm)?;
        if !["label_values", "string_map_data", "string_list_data"]
            .iter()
            .any(|member| record.get(member).is_some())
        {
            continue;
        }
        known = true;
        if let Some(post) = read_record(&record, notes) {
            add(posts, post);
        }
    }
    if known {
        Ok(())
    } else {
        Err(Refusal::UnknownForm)
    }
}

/// The records of a list, which is either the document itself or each list that is a member of it.
struct Records<'a>(Vec<&'a RawValue>);

impl<'de> Deserialize<'de> for Records<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RecordsVisitor)
    }
}

struct RecordsVisitor;

impl<'de> Visitor<'de> for RecordsVisitor {
    type Value = Records<'de>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a list of records, or an object with such a list")
    }

    /// Keeps one record more than the limit, so that the caller sees that there are too many.
    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
        let mut records = Vec::new();
        while records.len() <= MAX_RECORDS {
            match sequence.next_element()? {
                Some(record) => records.push(record),
                None => return Ok(Records(records)),
            }
        }
        while sequence.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Records(records))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut records = None;
        while map.next_key::<IgnoredAny>()?.is_some() {
            let member: &RawValue = map.next_value()?;
            if member.get().starts_with('[') {
                let Records(list) = serde_json::from_str(member.get()).map_err(A::Error::custom)?;
                let records = records.get_or_insert_with(Vec::new);
                records.extend(list);
                records.truncate(MAX_RECORDS + 1);
            }
        }
        records
            .map(Records)
            .ok_or_else(|| A::Error::custom("no member is a list"))
    }
}

/// One label of a record, repaired, and its value as the export has it.
struct Field<'a> {
    label: String,
    value: Option<&'a str>,
}

/// The labels of a record in both forms: a list of objects, or a map.
fn fields(record: &Value) -> Vec<Field<'_>> {
    let listed = record
        .get("label_values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|holder| Some((holder.get("label")?.as_str()?, holder)));
    let mapped = record
        .get("string_map_data")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(label, holder)| (label.as_str(), holder));
    listed
        .chain(mapped)
        .map(|(label, holder)| Field {
            label: repaired(label),
            value: holder.get("value").and_then(Value::as_str),
        })
        .collect()
}

fn read_record(record: &Value, notes: &mut Vec<Note>) -> Option<SavedPost> {
    let fields = fields(record);
    let labels = || {
        fields
            .iter()
            .take(MAX_DETAILS)
            .map(|field| detail(&field.label))
            .collect()
    };
    let mut note = |kind, code: Option<&str>, details| {
        notes.push(Note {
            kind,
            code: code.map(str::to_owned),
            details,
        });
    };
    let is_text =
        |field: &&Field<'_>| TEXT_LABELS.contains(&field.label.trim().to_lowercase().as_str());
    // An address inside the text belongs to the words of the author.
    let texts: Vec<&str> = fields
        .iter()
        .filter(is_text)
        .filter_map(|field| field.value)
        .collect();
    let permalink = match address(record, &texts) {
        Address::One(permalink) => permalink,
        Address::None => {
            note(NoteKind::LinkNotFound, None, labels());
            return None;
        }
        Address::Several(codes) => {
            note(NoteKind::AmbiguousLink, None, codes);
            return None;
        }
    };
    let code = permalink.code();
    let text = texts
        .iter()
        .find(|text| !text.trim().is_empty())
        .map(|text| repaired(text));
    if !fields.iter().any(|field| is_text(&field)) {
        note(NoteKind::TextLabelUnknown, Some(code), labels());
    }
    let storable = text
        .as_deref()
        .is_none_or(|text| PostText::parse(text).is_ok());
    if !storable {
        note(NoteKind::TextNotStorable, Some(code), Vec::new());
    }
    Some(SavedPost {
        code: code.to_owned(),
        permalink: permalink.as_str().to_owned(),
        text: text.filter(|_| storable),
        saved_at: saved_at(record),
    })
}

/// Adds a post, or joins it with the same one from another list: the newest text stays, and an
/// address with the handle.
fn add(posts: &mut BTreeMap<String, SavedPost>, post: SavedPost) {
    let Some(known) = posts.get_mut(&post.code) else {
        posts.insert(post.code.clone(), post);
        return;
    };
    let newer = post.saved_at > known.saved_at;
    if post.text.is_some() && (newer || known.text.is_none()) {
        known.text = post.text;
    }
    known.saved_at = known.saved_at.max(post.saved_at);
    if post.permalink.contains("/@") {
        known.permalink = post.permalink;
    }
}

enum Address {
    None,
    One(Permalink),
    Several(Vec<String>),
}

/// Finds the address of the saved post by the form of the address, because every label depends on
/// the language. A member `href` counts before any other string, and then the one that is nearest
/// to the record, because a quoted post is deeper in it.
fn address(record: &Value, texts: &[&str]) -> Address {
    let mut found = Vec::new();
    addresses(record, 0, false, texts, &mut found);
    let Some(best) = found.iter().map(|(rank, _)| *rank).min() else {
        return Address::None;
    };
    found.retain(|(rank, _)| *rank == best);
    // Of two addresses of one post, the one with the handle says more: `@` sorts before `t`.
    found.sort_by(|(_, one), (_, other)| {
        (one.code(), one.as_str()).cmp(&(other.code(), other.as_str()))
    });
    found.dedup_by(|(_, one), (_, other)| one.code() == other.code());
    match found.pop() {
        Some((_, permalink)) if found.is_empty() => Address::One(permalink),
        last => Address::Several(
            found
                .iter()
                .chain(&last)
                .take(MAX_DETAILS)
                .map(|(_, permalink)| permalink.code().to_owned())
                .collect(),
        ),
    }
}

type Found = ((bool, usize), Permalink);

fn addresses(value: &Value, depth: usize, href: bool, texts: &[&str], found: &mut Vec<Found>) {
    match value {
        Value::String(string) if !texts.contains(&string.as_str()) => {
            if let Ok(address) = CanonicalizedUrl::try_from(string.as_str()) {
                found.push(((!href, depth), address.permalink().clone()));
            }
        }
        Value::Array(items) => {
            for item in items {
                addresses(item, depth + 1, href, texts, found);
            }
        }
        Value::Object(members) => {
            for (name, member) in members {
                addresses(member, depth + 1, name == "href", texts, found);
            }
        }
        _ => {}
    }
}

/// When the user saved the post: the time of the record, or the newest one below it.
fn saved_at(record: &Value) -> Option<DateTime<Utc>> {
    let time = |holder: &Value| {
        let seconds = holder.get("timestamp")?.as_i64().filter(|time| *time > 0)?;
        DateTime::from_timestamp(seconds, 0)
    };
    let mapped = record
        .get("string_map_data")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(serde_json::Map::values);
    let listed = record
        .get("string_list_data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    time(record).or_else(|| mapped.chain(listed).filter_map(time).max())
}

/// Meta writes each byte of a UTF-8 text as one character. The text comes back when every character
/// is one byte and all of them decode. Any other text is correct as it is.
fn repaired(text: &str) -> String {
    let bytes: Option<Vec<u8>> = text
        .chars()
        .map(|character| u8::try_from(character).ok())
        .collect();
    bytes
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| text.to_owned())
}

/// A name from the archive in a form that a row and a log line can hold.
fn detail(name: &str) -> String {
    name.chars()
        .filter(|character| !character.is_control())
        .take(MAX_DETAIL_CHARACTERS)
        .collect()
}
