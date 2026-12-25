//! What the parser reads out of a synthetic Data Export, and which exports it refuses.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "assertions over synthetic archives"
)]

use std::io::{Cursor, Write as _};

use ratatoskr_threads_archive::data_export::saved_posts::{
    Note, NoteKind, ReadError, Refusal, SavedPosts, read_saved_posts,
};
use ratatoskr_threads_archive::test_support::export_fixture::{
    SAVED, export, mapped_post, saved_post, zip,
};
use serde_json::{Value, json};
use uuid::Uuid;

const IN_INSTAGRAM: &str = "your_instagram_activity/threads/saved_threads.json";
const SAVED_AT: i64 = 1_786_948_200;

fn try_read(archive: &[u8]) -> Result<SavedPosts, ReadError> {
    let path = std::env::temp_dir().join(format!("threads-saved-posts-{}", Uuid::now_v7()));
    std::fs::write(&path, archive).expect("the archive is written");
    let result = read_saved_posts(&path);
    std::fs::remove_file(&path).expect("the archive is removed");
    result
}

fn read(archive: &[u8]) -> SavedPosts {
    try_read(archive).expect("the export is read")
}

fn read_posts(posts: &[Value]) -> SavedPosts {
    read(&export(posts).expect("a synthetic export"))
}

fn refusal(entries: &[(&str, &[u8])]) -> Refusal {
    refusal_of(&zip(entries).expect("a synthetic archive"))
}

fn refusal_of(archive: &[u8]) -> Refusal {
    match try_read(archive) {
        Err(ReadError::Refused(refusal)) => refusal,
        other => panic!("the export is not refused: {other:?}"),
    }
}

/// The code and the text of each post.
fn texts(read: &SavedPosts) -> Vec<(&str, Option<&str>)> {
    read.posts
        .iter()
        .map(|post| (post.code.as_str(), post.text.as_deref()))
        .collect()
}

fn note(kind: NoteKind, code: Option<&str>, details: &[&str]) -> Note {
    Note {
        kind,
        code: code.map(str::to_owned),
        details: details.iter().map(|&detail| detail.to_owned()).collect(),
    }
}

/// What Meta writes for a text outside ASCII: each byte of its UTF-8 form as one character.
fn damaged(text: &str) -> String {
    text.bytes().map(char::from).collect()
}

#[test]
fn a_saved_post_has_its_code_its_address_its_text_and_its_time() {
    let read = read_posts(&[saved_post("Cx_1-a", "Caption", "One\ntwo", SAVED_AT)]);
    let [post] = &read.posts[..] else {
        panic!("one post, not {:?}", read.posts);
    };
    assert_eq!(post.code, "Cx_1-a");
    assert_eq!(post.permalink, "https://www.threads.net/t/Cx_1-a");
    assert_eq!(post.text.as_deref(), Some("One\ntwo"));
    assert_eq!(post.saved_at.expect("a time").timestamp(), SAVED_AT);
    assert_eq!(read.notes, []);
}

#[test]
fn both_containers_and_a_repacked_one_are_read() {
    let list = json!([saved_post("Cx1", "Caption", "One", SAVED_AT)]).to_string();
    for name in [
        SAVED,
        IN_INSTAGRAM,
        "threads-user-2026/your_instagram_activity/threads/saved_threads.json",
    ] {
        let archive = zip(&[
            ("personal_information/a.json", b"{"),
            (name, list.as_bytes()),
        ])
        .expect("a synthetic archive");
        assert_eq!(texts(&read(&archive)), [("Cx1", Some("One"))], "{name}");
    }
    let other_folder = "other_threads/saved_threads.json";
    assert_eq!(
        refusal(&[(other_folder, list.as_bytes())]),
        Refusal::NoSavedPosts
    );
}

#[test]
fn the_older_form_with_a_map_is_read() {
    let listed = json!({
        "title": "author",
        "string_list_data": [
            {"href": "https://www.threads.net/@author/post/Cx2", "value": "", "timestamp": SAVED_AT},
        ],
    });
    let list = json!({"text_post_app_text_post_app_saved_posts": [
        mapped_post("Cx1", "Caption", "One", SAVED_AT), listed]});
    let read = read(&zip(&[(SAVED, list.to_string().as_bytes())]).expect("a synthetic archive"));
    assert_eq!(texts(&read), [("Cx1", Some("One")), ("Cx2", None)]);
    assert_eq!(
        read.posts[1].permalink,
        "https://www.threads.net/@author/post/Cx2"
    );
    for post in &read.posts {
        assert_eq!(post.saved_at.expect("a time").timestamp(), SAVED_AT);
    }
    assert_eq!(
        read.notes,
        [note(NoteKind::TextLabelUnknown, Some("Cx2"), &[])]
    );
}

#[test]
fn a_link_is_found_in_any_language_and_a_text_only_under_a_known_label() {
    let mut other = saved_post("Cx1", "Beschriftung", "Worte", SAVED_AT);
    other["label_values"][0]["label"] = "Adresse".into();
    let read = read_posts(&[other, saved_post("Cx2", "Подпись", "Слова", SAVED_AT)]);
    assert_eq!(texts(&read), [("Cx1", None), ("Cx2", Some("Слова"))]);
    assert_eq!(
        read.notes,
        [note(
            NoteKind::TextLabelUnknown,
            Some("Cx1"),
            &["Adresse", "Beschriftung", "Title"]
        )]
    );
}

#[test]
fn a_post_without_words_is_complete() {
    let read = read_posts(&[saved_post("Cx1", "Caption", " ", SAVED_AT)]);
    assert_eq!(texts(&read), [("Cx1", None)]);
    assert_eq!(read.notes, []);
}

#[test]
fn damaged_characters_are_repaired_when_all_of_them_decode() {
    let read = read_posts(&[
        saved_post("Cx1", "Caption", &damaged("Café — да 🙂"), SAVED_AT),
        saved_post("Cx2", &damaged("Подпись"), "Plain", SAVED_AT),
        // A correct text that only looks like single bytes, and one with a character above them.
        saved_post("Cx3", "Caption", "Café", SAVED_AT),
        saved_post("Cx4", "Caption", &format!("{} да", damaged("é")), SAVED_AT),
    ]);
    let kept = format!("{} да", damaged("é"));
    assert_eq!(
        texts(&read),
        [
            ("Cx1", Some("Café — да 🙂")),
            ("Cx2", Some("Plain")),
            ("Cx3", Some("Café")),
            ("Cx4", Some(kept.as_str())),
        ]
    );
}

#[test]
fn a_record_without_one_certain_post_becomes_a_note() {
    let mut no_link = saved_post(
        "Cx1",
        "Caption",
        "https://www.threads.com/t/InText",
        SAVED_AT,
    );
    no_link["label_values"]
        .as_array_mut()
        .expect("labels")
        .remove(0);
    let mut two = saved_post("Cx2", "Caption", "Two", SAVED_AT);
    let another = json!({"label": "Link", "value": "", "href": "https://www.threads.com/t/Cx3"});
    two["label_values"]
        .as_array_mut()
        .expect("labels")
        .push(another);
    let large = saved_post("Cx4", "Caption", &"x".repeat(1024 * 1024), SAVED_AT);
    let good = saved_post("Cx5", "Caption", "Good", SAVED_AT);

    let read = read_posts(&[no_link, two, large, good]);
    assert_eq!(texts(&read), [("Cx5", Some("Good"))]);
    assert_eq!(
        read.notes,
        [
            note(NoteKind::LinkNotFound, None, &["Caption", "Title"]),
            note(NoteKind::AmbiguousLink, None, &["Cx2", "Cx3"]),
            note(NoteKind::RecordTooLarge, None, &[]),
        ]
    );
}

/// A saved post can quote another one, which is deeper in the record.
#[test]
fn an_address_deeper_in_the_record_does_not_compete() {
    let mut post = saved_post("Cx1", "Caption", "Words", SAVED_AT);
    post["label_values"]
        .as_array_mut()
        .expect("labels")
        .push(json!({"title": "Quoted", "dict": [{"title": "", "dict": [
            {"label": "URL", "href": "https://www.threads.com/t/Quoted1"}]}]}));
    let read = read_posts(&[post]);
    assert_eq!(texts(&read), [("Cx1", Some("Words"))]);
}

#[test]
fn a_text_that_no_fact_can_carry_is_left_out() {
    let read = read_posts(&[
        saved_post("Cx1", "Caption", "a\u{0}b", SAVED_AT),
        saved_post("Cx2", "Caption", &"x".repeat(65_537), SAVED_AT),
    ]);
    assert_eq!(texts(&read), [("Cx1", None), ("Cx2", None)]);
    assert_eq!(
        read.notes,
        [
            note(NoteKind::TextNotStorable, Some("Cx1"), &[]),
            note(NoteKind::TextNotStorable, Some("Cx2"), &[]),
        ]
    );
}

#[test]
fn a_post_that_comes_twice_is_one_post_with_its_newest_text() {
    let list = |post: Value| json!([post]).to_string();
    let first = list(saved_post("Cx1", "Caption", "New", SAVED_AT + 1));
    let second = list(json!({"timestamp": SAVED_AT, "label_values": [
        {"label": "URL", "href": "https://www.threads.com/@Author/post/Cx1"},
        {"label": "Caption", "value": "Old"}]}));
    let read = read(
        &zip(&[(SAVED, first.as_bytes()), (IN_INSTAGRAM, second.as_bytes())])
            .expect("a synthetic archive"),
    );
    assert_eq!(texts(&read), [("Cx1", Some("New"))]);
    assert_eq!(
        read.posts[0].permalink,
        "https://www.threads.net/@author/post/Cx1"
    );
    assert_eq!(
        read.posts[0].saved_at.expect("a time").timestamp(),
        SAVED_AT + 1
    );
}

#[test]
fn an_empty_list_is_an_export_without_saved_posts() {
    assert_eq!(read_posts(&[]), SavedPosts::default());
}

#[test]
fn the_other_files_of_threads_are_named_and_not_read() {
    let list = json!([saved_post("Cx1", "Caption", "One", SAVED_AT)]).to_string();
    let read = read(
        &zip(&[
            ("threads/threads_and_replies.json", b"{broken"),
            ("threads/liked_threads.json", b"[]"),
            ("connections/followers.json", b"[]"),
            (SAVED, list.as_bytes()),
        ])
        .expect("a synthetic archive"),
    );
    assert_eq!(texts(&read), [("Cx1", Some("One"))]);
    assert_eq!(
        read.notes,
        [
            note(NoteKind::FileNotRead, None, &["threads_and_replies.json"]),
            note(NoteKind::FileNotRead, None, &["liked_threads.json"]),
        ]
    );
}

#[test]
fn an_export_that_the_user_can_replace_is_refused_with_its_reason() {
    let list = json!([saved_post("Cx1", "Caption", "One", SAVED_AT)]).to_string();
    let html = "threads/saved_threads.html";
    for (entries, expected) in [
        (vec![(html, "<html>")], Refusal::HtmlFormat),
        (vec![("start_here.html", "<html>")], Refusal::HtmlFormat),
        (
            vec![(html, "<html>"), ("package.json", "{}")],
            Refusal::HtmlFormat,
        ),
        (vec![("media/a.jpg", "x")], Refusal::NoSavedPosts),
        (
            vec![("threads/liked_threads.json", "[]")],
            Refusal::NoSavedPosts,
        ),
        (vec![], Refusal::NoSavedPosts),
        (vec![(SAVED, "{\"a\":")], Refusal::UnknownForm),
        (vec![(SAVED, "\"text\"")], Refusal::UnknownForm),
        (vec![(SAVED, "{\"a\":1}")], Refusal::UnknownForm),
        (vec![(SAVED, "[1,2]")], Refusal::UnknownForm),
    ] {
        let entries: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(name, body)| (*name, body.as_bytes()))
            .collect();
        assert_eq!(refusal(&entries), expected, "{entries:?}");
    }
    assert_eq!(refusal_of(b"no archive"), Refusal::DamagedArchive);
    assert_eq!(refusal_of(b""), Refusal::DamagedArchive);
    let archive = zip(&[(SAVED, list.as_bytes())]).expect("a synthetic archive");
    let half = &archive[..archive.len() / 2];
    assert_eq!(refusal_of(half), Refusal::DamagedArchive);
}

#[test]
fn a_list_whose_bytes_changed_is_a_damaged_archive() {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file(SAVED, stored).expect("an entry");
    writer.write_all(b"[]          ").expect("a body");
    let mut archive = writer.finish().expect("an archive").into_inner();
    let body = archive
        .windows(3)
        .position(|window| window == b"[] ")
        .expect("the body");
    archive[body + 5] = b'\n';
    assert_eq!(refusal_of(&archive), Refusal::DamagedArchive);
}

/// Gives an archive the larger form of the directory end, which holds the number of `entries`.
fn with_zip64_directory(archive: &[u8], entries: u64) -> Vec<u8> {
    let position = archive.len() - 22;
    let (body, end) = archive.split_at(position);
    let number =
        |at: usize| u32::from_le_bytes(end[at..at + 4].try_into().expect("four bytes")).into();
    let mut large = body.to_vec();
    large.extend(b"PK\x06\x06");
    large.extend(44_u64.to_le_bytes());
    large.extend([45, 0, 45, 0]);
    large.extend([0; 8]);
    for value in [entries, entries, number(12), number(16)] {
        large.extend(value.to_le_bytes());
    }
    large.extend(b"PK\x06\x07");
    large.extend(0_u32.to_le_bytes());
    large.extend(u64::try_from(position).expect("a position").to_le_bytes());
    large.extend(1_u32.to_le_bytes());
    large.extend(b"PK\x05\x06\0\0\0\0");
    large.extend([0xff; 12]);
    large.extend([0, 0]);
    large
}

/// Edge accepts the larger form of the directory also when nothing needs it.
#[test]
fn a_small_archive_with_a_zip64_directory_is_read() {
    let archive = export(&[saved_post("Cx1", "Caption", "One", SAVED_AT)]).expect("an export");
    let archive = with_zip64_directory(&archive, 2);
    assert_eq!(texts(&read(&archive)), [("Cx1", Some("One"))]);
}

#[test]
fn an_archive_beyond_a_bound_is_refused() {
    // A directory of entries without a name and a body, and its end.
    let mut entry = [0; 46];
    entry[..4].copy_from_slice(b"PK\x01\x02");
    let mut archive = entry.repeat(100_001);
    let size = u32::try_from(archive.len()).expect("a size");
    archive.extend(b"PK\x05\x06\0\0\0\0\xff\xff\xff\xff");
    archive.extend(size.to_le_bytes());
    archive.extend([0; 6]);
    // Sixteen bits hold no more than 65,535 entries, so the larger directory has to count them.
    let archive = with_zip64_directory(&archive, 100_001);
    assert_eq!(refusal_of(&archive), Refusal::TooLarge);

    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file(SAVED, stored).expect("an entry");
    writer
        .write_all(&vec![b' '; 64 * 1024 * 1024 + 1])
        .expect("a body");
    let archive = writer.finish().expect("an archive").into_inner();
    assert_eq!(refusal_of(&archive), Refusal::TooLarge);

    let many = format!("[{}0]", "0,".repeat(50_000));
    assert_eq!(refusal(&[(SAVED, many.as_bytes())]), Refusal::TooLarge);
}
