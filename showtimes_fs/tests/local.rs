//! Tests for the local storage

use showtimes_fs::{FsFileKind, FsPool, local::LocalFs};

#[tokio::test]
async fn files_stay_inside_the_storage() {
    let root = std::env::temp_dir().join(format!("showtimes-fs-{}", std::process::id()));
    let storage = root.join("storage");
    std::fs::create_dir_all(storage.join("images/a")).unwrap();
    std::fs::write(root.join("secret"), "secret").unwrap();
    let fs = FsPool::LocalFs(LocalFs::new(storage));
    let images = Some(FsFileKind::Images);

    // Neither directory exists yet
    let content = std::io::Cursor::new(b"image".to_vec());
    let saved = fs
        .file_stream_upload("key", "cover.png", content, Some("parent"), images.clone())
        .await
        .unwrap();
    assert_eq!(saved.size, 5);

    let outside = [
        ("../..", "secret", None),
        ("..", "../secret", None),
        ("a", "../../../secret", None),
        ("a", "..\\..\\..\\secret", None),
        ("..", "secret", Some("..")),
        ("a", "secret", Some("../../..")),
        ("", "secret", None),
        ("a", "..", None),
    ];
    for (key, name, parent) in outside {
        let found = fs.file_stat(key, name, parent, images.clone()).await;
        assert!(found.is_err(), "{parent:?} {key} {name}");
        let mut content = vec![];
        let read = fs
            .file_stream_download(key, name, &mut content, parent, images.clone())
            .await;
        assert!(
            read.is_err() && content.is_empty(),
            "{parent:?} {key} {name}"
        );
    }
    // Would be everything in the storage
    assert!(fs.directory_delete("", None, images.clone()).await.is_err());
    assert!(
        fs.directory_delete("..", None, images.clone())
            .await
            .is_err()
    );
    fs.directory_delete("key", Some("parent"), images)
        .await
        .unwrap();
}
