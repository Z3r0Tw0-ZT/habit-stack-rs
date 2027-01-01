use age::secrecy::SecretString;
use chrono::{NaiveDate, NaiveDateTime};
use habit_stack_rs::journal::Journal;
use habit_stack_rs::storage::Storage;
use habit_stack_rs::{backup, photos};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageEncoder, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use std::io::Cursor;
use std::path::PathBuf;
use tempfile::{tempdir, NamedTempFile, TempDir};
use uuid::Uuid;

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, d).unwrap()
}

fn now() -> NaiveDateTime {
    day(20).and_hms_opt(9, 0, 0).unwrap()
}

fn storage() -> (Storage, NamedTempFile) {
    let db = NamedTempFile::new().unwrap();
    (Storage::new(db.path()).unwrap(), db)
}

fn password() -> SecretString {
    SecretString::from("correct horse".to_string())
}

/// A camera's kind of file: lying on its side, with a note inside saying so and
/// one saying where it was taken. The left half is red, the right half blue.
fn camera_file(width: u32, height: u32) -> Vec<u8> {
    let picture = RgbImage::from_fn(width, height, |x, _| {
        if x < width / 2 { Rgb([220, 20, 20]) } else { Rgb([20, 20, 220]) }
    });
    let mut exif = b"II*\0\x08\0\0\0\x02\0".to_vec();
    // Orientation 6: turn a quarter clockwise to see it upright.
    exif.extend(b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0");
    // An image description, pointing at the text after the directory.
    exif.extend(b"\x0e\x01\x02\0\x0f\0\0\0\x26\0\0\0");
    exif.extend(b"\0\0\0\0");
    exif.extend(b"51.5007 0.1246\0");

    let mut file = Vec::new();
    let mut encoder = JpegEncoder::new(&mut file);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.encode_image(&picture).unwrap();
    assert!(file.windows(7).any(|w| w == b"51.5007"));
    file
}

fn small_jpeg(shade: u8) -> Vec<u8> {
    let mut file = Cursor::new(Vec::new());
    DynamicImage::from(RgbImage::from_pixel(8, 8, Rgb([shade; 3])))
        .write_to(&mut file, ImageFormat::Jpeg)
        .unwrap();
    file.into_inner()
}

#[test]
fn a_camera_picture_is_stored_upright_smaller_and_without_its_location() {
    let stored = photos::prepare(&camera_file(2400, 1200)).unwrap();
    assert!(!stored.windows(7).any(|w| w == b"51.5007"));
    assert!(!stored.windows(4).any(|w| w == b"Exif"));

    let picture = image::load_from_memory(&stored).unwrap().into_rgb8();
    assert_eq!(picture.dimensions(), (800, 1600));
    // Turned clockwise, what was on the left is now at the top.
    assert!(picture.get_pixel(400, 100)[0] > 150);
    assert!(picture.get_pixel(400, 1500)[2] > 150);
}

#[test]
fn small_pictures_keep_their_size_and_see_through_parts_turn_white() {
    let mut file = Cursor::new(Vec::new());
    DynamicImage::from(RgbaImage::from_pixel(30, 20, Rgba([0, 0, 0, 0])))
        .write_to(&mut file, ImageFormat::Png)
        .unwrap();
    let stored = photos::prepare(file.get_ref()).unwrap();
    let picture = photos::decode(&stored, 1600).unwrap();
    assert_eq!(picture.dimensions(), (30, 20));
    assert!(picture.get_pixel(15, 10).0.iter().all(|c| *c > 250));
    assert_eq!(photos::decode(&stored, 15).unwrap().dimensions(), (15, 10));
}

#[test]
fn other_files_are_refused() {
    assert!(photos::prepare(b"a shopping list").is_err());
    assert!(photos::prepare(&[]).is_err());
    let cut_off = &camera_file(200, 100)[..40];
    assert!(photos::prepare(cut_off).is_err());
}

#[test]
fn photos_belong_to_their_day_and_keep_their_order() {
    let (storage, _db) = storage();
    let mut journal = Journal::load(&storage, day(20)).unwrap();
    for shade in [10, 20, 30] {
        journal.add_photo(&storage, &small_jpeg(shade)).unwrap();
    }
    let ids = journal.draft().photos.clone();

    // A later photo still goes last when an earlier one is gone.
    journal.remove_photo(&storage, ids[0]).unwrap();
    journal.add_photo(&storage, &small_jpeg(40)).unwrap();
    let ids = journal.draft().photos.clone();
    assert_eq!(ids.len(), 3);

    let mut journal = Journal::load(&storage, day(20)).unwrap();
    assert_eq!(journal.draft().photos, ids);
    assert_eq!(journal.photo(&storage, ids[2]).unwrap(), small_jpeg(40));

    journal.add_photo(&storage, &small_jpeg(50)).unwrap();
    assert!(journal.add_photo(&storage, &small_jpeg(60)).is_err(), "four at most");
    assert_eq!(storage.photo_ids().unwrap().len(), 4);

    journal.open(&storage, day(19), day(20)).unwrap();
    assert!(journal.draft().photos.is_empty());
}

#[test]
fn a_photo_alone_keeps_an_entry_and_removing_it_removes_the_entry() {
    let (storage, _db) = storage();
    let mut journal = Journal::load(&storage, day(20)).unwrap();
    journal.set_text("Short");
    journal.add_photo(&storage, &small_jpeg(10)).unwrap();
    assert!(!journal.is_unsaved(), "the text is saved along with it");

    journal.set_text("");
    journal.save(&storage).unwrap();
    assert_eq!(storage.journal_rows().unwrap().len(), 1);

    journal.remove_photo(&storage, journal.draft().photos[0]).unwrap();
    assert!(storage.journal_rows().unwrap().is_empty());
    assert!(storage.photo_ids().unwrap().is_empty());
}

/// Two days with photos, backed up. The photos are the size of real ones, so
/// they span several of the pieces an encrypted file is made of.
fn sample_backup() -> (Storage, NamedTempFile, PathBuf, TempDir) {
    let (from, db) = storage();
    let mut journal = Journal::load(&from, day(20)).unwrap();
    for (d, sizes) in [(19, vec![300_000, 5]), (20, vec![70_000])] {
        journal.open(&from, day(d), day(20)).unwrap();
        journal.set_text("With photos");
        for size in sizes {
            journal.add_photo(&from, &vec![d as u8; size]).unwrap();
        }
    }
    let dir = tempdir().unwrap();
    let path = dir.path().join("backup");
    backup::write_encrypted(&from, &path, password(), now()).unwrap();
    (from, db, path, dir)
}

fn all_photos(storage: &Storage) -> Vec<(Uuid, NaiveDate, Vec<u8>)> {
    let ids = storage.photo_ids().unwrap();
    ids.iter().map(|(id, date)| (*id, *date, storage.photo(*id).unwrap())).collect()
}

#[test]
fn a_backup_carries_the_photos() {
    let (from, _db, path, _dir) = sample_backup();
    let (to, _db2) = storage();
    let mut journal = Journal::load(&to, day(20)).unwrap();
    journal.add_photo(&to, &small_jpeg(1)).unwrap();

    backup::restore(&to, &path, &password()).unwrap();
    assert_eq!(all_photos(&to), all_photos(&from));
    assert_eq!(all_photos(&to).len(), 3);
}

#[test]
fn a_backup_damaged_among_the_photos_changes_nothing() {
    let (_from, _db, path, _dir) = sample_backup();
    let (to, _db2) = storage();
    let mut journal = Journal::load(&to, day(20)).unwrap();
    journal.add_photo(&to, &small_jpeg(1)).unwrap();
    let before = all_photos(&to);

    let good = std::fs::read(&path).unwrap();
    let mut flipped = good.clone();
    flipped[200_000] ^= 1;
    for bad in [flipped, good[..250_000].to_vec()] {
        std::fs::write(&path, bad).unwrap();
        // What is asked before restoring reads only the start, which is fine.
        assert!(backup::read(&path, &password()).is_ok());
        assert!(backup::restore(&to, &path, &password()).is_err());
        assert_eq!(all_photos(&to), before);
    }
}

#[test]
fn bad_photo_lists_reject_the_backup() {
    let (from, _db, _path, _dir) = sample_backup();
    let good = backup::to_json(&from, now()).unwrap();
    let id = from.photo_ids().unwrap()[0].0.to_string();
    for bad in ["../../habits.db", ""] {
        assert!(backup::parse(&good.replace(&id, bad)).is_err());
    }
    assert!(backup::parse(&good.replace("\"photos\"", "\"fotos\"")).is_err());
}
