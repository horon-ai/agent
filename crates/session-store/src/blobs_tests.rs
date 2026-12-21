use super::{REOPENS, new_file, open_checked, options};
use std::cell::Cell;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// A folder of this test alone, on every platform.
fn folder() -> PathBuf {
    let folder = std::env::temp_dir().join(format!("horon-blobs-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&folder).expect("a folder");
    folder
}

/// Two private files that differ in every identity a platform compares.
fn two_files(folder: &Path) -> (PathBuf, PathBuf) {
    let (named, other) = (folder.join("named"), folder.join("other"));
    new_file(&other).expect("the other file");
    // Windows compares creation times, which advance in ticks.
    std::thread::sleep(std::time::Duration::from_millis(50));
    new_file(&named).expect("the named file");
    (named, other)
}

/// The first open gets the file that a rename then takes the name from.
#[test]
fn a_file_replaced_while_it_is_opened_is_opened_again() {
    let folder = folder();
    let (named, replaced) = two_files(&folder);
    let opens = Cell::new(0);
    let file = open_checked(&named, || {
        let first = opens.replace(opens.get() + 1) == 0;
        options().read(true).open(if first { &replaced } else { &named })
    });
    assert!(file.is_ok(), "{file:?}");
    assert_eq!(opens.get(), 2);
}

#[test]
fn a_file_that_is_never_the_one_its_path_names_is_refused() {
    let folder = folder();
    let (named, other) = two_files(&folder);
    let opens = Cell::new(0);
    let error = open_checked(&named, || {
        opens.set(opens.get() + 1);
        options().read(true).open(&other)
    })
    .expect_err("another file");
    assert_eq!((error.kind(), opens.get()), (ErrorKind::PermissionDenied, REOPENS + 1));
}
