//! Tests for creating, extracting and browsing tar, tar.gz and 7z archives.
//! Every test works in its own folder under the system temp folder.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use super::Control;
use super::archive::{
    ArchiveFormat, compress_as, create_archive, extract, extract_selected, is_archive, recognise,
};
use super::archive_browse::list_archive;

/// A fresh folder for one test. Any earlier run with the same name is removed.
fn sandbox(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("filemanager-archive-{name}-{}", std::process::id()));
    fs::remove_dir_all(&root).ok();
    fs::create_dir_all(&root).unwrap();
    root
}

/// A source folder with a nested file, an empty folder and a top-level file.
fn sample_source(root: &Path) -> PathBuf {
    let source = root.join("photos");
    fs::create_dir_all(source.join("2026/jan")).unwrap();
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("2026/jan/one.txt"), "first").unwrap();
    fs::write(source.join("2026/two.txt"), "second").unwrap();
    fs::write(source.join("top.txt"), "top").unwrap();
    source
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn every_format_round_trips_and_can_be_browsed() {
    let root = sandbox("round-trip");
    let source = sample_source(&root);
    let formats = [
        ArchiveFormat::Zip,
        ArchiveFormat::Tar,
        ArchiveFormat::TarGz,
        ArchiveFormat::SevenZ,
    ];
    for format in formats {
        let folder = root.join(format!("out-{format:?}"));
        fs::create_dir_all(&folder).unwrap();
        let archive = compress_as(
            std::slice::from_ref(&source),
            &folder,
            format,
            &Control::default(),
        )
        .unwrap();
        assert!(archive.to_string_lossy().ends_with(format.extension()));

        let listing = list_archive(&archive).unwrap();
        let top: Vec<_> = listing
            .folder("")
            .into_iter()
            .map(|item| (item.name, item.is_dir))
            .collect();
        // The source folder itself is the one top-level item.
        assert_eq!(top, [("photos".into(), true)], "{format:?}");
        let inside: Vec<_> = listing
            .folder("photos")
            .into_iter()
            .map(|item| (item.name, item.is_dir))
            .collect();
        assert_eq!(
            inside,
            [
                ("2026".into(), true),
                ("empty".into(), true),
                ("top.txt".into(), false),
            ],
            "{format:?}"
        );
        let year: Vec<_> = listing
            .folder("photos/2026")
            .into_iter()
            .map(|item| item.path)
            .collect();
        assert_eq!(
            year,
            ["photos/2026/jan", "photos/2026/two.txt"],
            "{format:?}"
        );

        // Extracting everything gives back the same files.
        let target = root.join(format!("back-{format:?}"));
        fs::create_dir_all(&target).unwrap();
        let extracted = extract(&archive, &target, &Control::default()).unwrap();
        assert_eq!(
            read(&extracted.join("photos/2026/jan/one.txt")),
            "first",
            "{format:?}"
        );
        assert_eq!(read(&extracted.join("photos/top.txt")), "top", "{format:?}");
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn create_archive_writes_into_destination_for_tar_and_7z() {
    let root = sandbox("create-destination");
    let source = sample_source(&root);
    let destination = root.join("chosen");
    fs::create_dir_all(&destination).unwrap();
    for format in [ArchiveFormat::Tar, ArchiveFormat::SevenZ] {
        create_archive(std::slice::from_ref(&source), &destination, format).unwrap();
        let archive = destination.join(format!("photos{}", format.extension()));
        assert!(archive.is_file(), "{format:?}");

        // Browsing lists the folder, then extraction gives back the file.
        let listing = list_archive(&archive).unwrap();
        assert_eq!(listing.folder("photos").len(), 3, "{format:?}");
        let target = root.join(format!("create-back-{format:?}"));
        fs::create_dir_all(&target).unwrap();
        let extracted = extract(&archive, &target, &Control::default()).unwrap();
        assert_eq!(read(&extracted.join("photos/2026/two.txt")), "second");
    }
    // A second archive of the same kind gets a new name, never an overwrite.
    create_archive(
        std::slice::from_ref(&source),
        &destination,
        ArchiveFormat::Tar,
    )
    .unwrap();
    assert!(destination.join("photos (2).tar").is_file());
    // A missing destination is refused and nothing is created.
    let missing = root.join("missing");
    assert!(create_archive(&[source], &missing, ArchiveFormat::Tar).is_err());
    assert!(!missing.exists());
    fs::remove_dir_all(root).ok();
}

#[test]
fn selected_entries_are_extracted_alone() {
    let root = sandbox("selected");
    let source = sample_source(&root);
    let archive = compress_as(&[source], &root, ArchiveFormat::TarGz, &Control::default()).unwrap();
    let target = root.join("picked");
    fs::create_dir_all(&target).unwrap();

    // A folder brings in everything inside it. A file on its own is also fine.
    let picked = vec!["photos/2026".to_string(), "photos/top.txt".to_string()];
    let folder = extract_selected(&archive, &target, &picked, &Control::default()).unwrap();
    assert_eq!(read(&folder.join("photos/2026/jan/one.txt")), "first");
    assert_eq!(read(&folder.join("photos/2026/two.txt")), "second");
    assert_eq!(read(&folder.join("photos/top.txt")), "top");
    assert!(!folder.join("photos/empty").exists());

    // Nothing picked, or nothing that matches, leaves no folder behind.
    assert!(extract_selected(&archive, &target, &[], &Control::default()).is_err());
    let missing = vec!["nowhere".to_string()];
    assert!(extract_selected(&archive, &target, &missing, &Control::default()).is_err());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
    fs::remove_dir_all(root).ok();
}

#[test]
fn failed_creation_leaves_no_archive() {
    let root = sandbox("failed-create");
    let source = sample_source(&root);
    let link = source.join("link");
    // Creating links can need a privilege on Windows. Without it, the case cannot run.
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(source.join("top.txt"), &link).is_ok();
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(source.join("top.txt"), &link).is_ok();
    if made {
        let folder = root.join("out");
        fs::create_dir_all(&folder).unwrap();
        for format in [
            ArchiveFormat::Tar,
            ArchiveFormat::TarGz,
            ArchiveFormat::SevenZ,
        ] {
            assert!(
                compress_as(
                    std::slice::from_ref(&source),
                    &folder,
                    format,
                    &Control::default()
                )
                .is_err(),
                "{format:?}"
            );
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn hostile_tar_is_refused_and_leaves_nothing() {
    let root = sandbox("hostile-tar");
    let archive = root.join("evil.tar");
    {
        let mut builder = tar::Builder::new(File::create(&archive).unwrap());
        // The name is written by hand, since the library refuses `..` itself.
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o644);
        let name = b"../escape.txt";
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_cksum();
        builder.append(&header, &b"evil"[..]).unwrap();
        builder.finish().unwrap();
    }
    let target = root.join("target");
    fs::create_dir_all(&target).unwrap();
    assert!(extract(&archive, &target, &Control::default()).is_err());
    assert!(!root.join("escape.txt").exists());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    fs::remove_dir_all(root).ok();
}

#[test]
fn listing_folders_derives_implied_folders_and_sorts() {
    let root = sandbox("listing");
    let archive = root.join("manual.tar");
    {
        let mut builder = tar::Builder::new(File::create(&archive).unwrap());
        for (name, data) in [
            ("zeta/deep/x.txt", "x"),
            ("Alpha.txt", "a"),
            ("beta.txt", "bb"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            builder
                .append_data(&mut header, name, data.as_bytes())
                .unwrap();
        }
        builder.finish().unwrap();
    }
    let listing = list_archive(&archive).unwrap();
    let top: Vec<_> = listing
        .folder("")
        .into_iter()
        .map(|i| (i.name, i.is_dir, i.size))
        .collect();
    assert_eq!(
        top,
        [
            ("zeta".to_string(), true, 0),
            ("Alpha.txt".to_string(), false, 1),
            ("beta.txt".to_string(), false, 2),
        ]
    );
    let inner = listing.folder("zeta/deep");
    assert_eq!(inner.len(), 1);
    assert_eq!(inner[0].path, "zeta/deep/x.txt");
    assert!(listing.folder("missing").is_empty());
    fs::remove_dir_all(root).ok();
}

#[test]
fn rar_is_detected_by_extension_and_missing_file_errors() {
    let root = sandbox("rar");
    assert_eq!(
        recognise(Path::new("Photos.RAR")),
        Some((ArchiveFormat::Rar, "Photos".to_string()))
    );
    assert!(!is_archive(Path::new("notes.txt")));
    let missing = root.join("missing.rar");
    assert!(list_archive(&missing).is_err());
    assert!(extract(&missing, &root, &Control::default()).is_err());
    assert!(
        compress_as(
            std::slice::from_ref(&root),
            &root,
            ArchiveFormat::Rar,
            &Control::default()
        )
        .is_err()
    );
    fs::remove_dir_all(root).ok();
}
