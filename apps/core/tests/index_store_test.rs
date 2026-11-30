use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn inserts_and_reads_search_item() {
    let db = nex_core::index_store::open_memory().unwrap();
    let item = nex_core::model::SearchItem::new("1", "app", "Code", "C:\\Code.exe")
        .with_usage(3, 1_700_000_000);

    nex_core::index_store::upsert_item(&db, &item).unwrap();
    let got = nex_core::index_store::get_item(&db, "1").unwrap().unwrap();

    assert_eq!(got.title, "Code");
    assert_eq!(got.use_count, 3);
    assert_eq!(got.last_accessed_epoch_secs, 1_700_000_000);
}

#[test]
fn persists_items_across_reopen() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir()
        .join("swiftfind")
        .join(format!("persist-test-{unique}.sqlite3"));

    {
        let db = nex_core::index_store::open_file(&db_path).unwrap();
        let item =
            nex_core::model::SearchItem::new("persist-1", "file", "Report", "C:\\Report.xlsx")
                .with_usage(7, 1_800_000_000);
        nex_core::index_store::upsert_item(&db, &item).unwrap();
    }

    let reopened = nex_core::index_store::open_file(&db_path).unwrap();
    let got = nex_core::index_store::get_item(&reopened, "persist-1")
        .unwrap()
        .unwrap();

    assert_eq!(got.title, "Report");
    assert_eq!(got.use_count, 7);
    assert_eq!(got.last_accessed_epoch_secs, 1_800_000_000);

    drop(reopened);
    std::fs::remove_file(&db_path).unwrap();
}

#[test]
fn persists_meta_values_across_reopen() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir()
        .join("swiftfind")
        .join(format!("meta-test-{unique}.sqlite3"));

    {
        let db = nex_core::index_store::open_file(&db_path).unwrap();
        nex_core::index_store::set_meta(&db, "provider_stamp:filesystem", "abc123").unwrap();
    }

    let reopened = nex_core::index_store::open_file(&db_path).unwrap();
    let value = nex_core::index_store::get_meta(&reopened, "provider_stamp:filesystem")
        .unwrap()
        .unwrap();
    assert_eq!(value, "abc123");

    drop(reopened);
    std::fs::remove_file(&db_path).unwrap();
}

#[test]
fn stores_and_reads_query_selection_memory() {
    let db = nex_core::index_store::open_memory().unwrap();
    nex_core::index_store::record_query_selection(&db, "vim", "all", "app:a", 100).unwrap();
    nex_core::index_store::record_query_selection(&db, "vim", "all", "app:a", 200).unwrap();
    nex_core::index_store::record_query_selection(&db, "vim", "all", "app:b", 150).unwrap();

    let rows = nex_core::index_store::list_query_selections(&db, "vim", "all", 10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "app:a");
    assert_eq!(rows[0].1, 2);
    assert_eq!(rows[0].2, 200);
}

#[test]
fn prefix_helpers_respect_folder_boundaries_and_like_escapes() {
    let db = nex_core::index_store::open_memory().unwrap();
    let rows = [
        ("folder:c:\\a\\foo", "folder", "foo", "C:\\a\\foo"),
        ("file:c:\\a\\foo\\x.txt", "file", "x.txt", "C:\\a\\foo\\x.txt"),
        ("file:c:\\a\\foo\\sub\\y.txt", "file", "y.txt", "C:\\a\\foo\\sub\\y.txt"),
        ("file:c:\\a\\foobar\\z.txt", "file", "z.txt", "C:\\a\\foobar\\z.txt"),
        ("file:c:\\a\\f_o\\w.txt", "file", "w.txt", "C:\\a\\f_o\\w.txt"),
    ];
    for (id, kind, title, path) in rows {
        nex_core::index_store::upsert_item(&db, &nex_core::model::SearchItem::new(id, kind, title, path))
            .unwrap();
    }

    let mut under = nex_core::index_store::list_item_ids_under_path(&db, "C:\\A\\Foo\\").unwrap();
    under.sort();
    assert_eq!(under, vec!["file:c:\\a\\foo\\sub\\y.txt", "file:c:\\a\\foo\\x.txt"]);
    // `_` is literal, not a LIKE wildcard.
    assert!(nex_core::index_store::list_item_ids_under_path(&db, "C:\\a\\fxo").unwrap().is_empty());
    assert_eq!(
        nex_core::index_store::count_file_folder_items_under_root(&db, "C:\\a").unwrap(),
        (4, 1)
    );

    let hits = nex_core::index_store::search_file_folder_items(&db, "Y.TXT", true, true, 10).unwrap();
    assert_eq!(hits.len(), 1);
    let folders_only = nex_core::index_store::search_file_folder_items(&db, "foo", false, true, 10).unwrap();
    assert!(folders_only.iter().all(|r| r.kind == "folder") && !folders_only.is_empty());
}

/// A scanner re-describing a row must never reset the usage counters the user
/// earned by opening it. The full discovery pass merges them before writing; the
/// watcher and USN-delta paths used to overwrite them with the zeros their
/// `SearchItem::new` row carries, so saving a document silently dropped it back
/// to zero (CIQ-276).
#[test]
fn scanner_upserts_never_reset_user_usage() {
    use nex_core::index_store::{get_item, merge_user_usage, upsert_item, upsert_items};
    use nex_core::model::SearchItem;

    let db = nex_core::index_store::open_memory().unwrap();
    let id = r"file:c:\docs\report.docx";
    let path = r"C:\docs\report.docx";

    let launched = SearchItem::new(id, "file", "report.docx", path)
        .with_usage(11, 1_700_000_000)
        .with_launch_usage(6, 1_700_000_050);
    upsert_item(&db, &launched).unwrap();

    // What the watcher or a journal delta builds: metadata only, no counters,
    // and an mtime in the place of an access time.
    let scanned = SearchItem::new(id, "file", "report.docx", path).with_usage(0, 1_600_000_000);

    let assert_counters_survived = |when: &str| {
        let got = get_item(&db, id).unwrap().unwrap();
        assert_eq!(got.use_count, 11, "use_count was reset by the {when} path");
        assert_eq!(got.launch_count, 6, "launch_count was reset by the {when} path");
        assert_eq!(got.last_accessed_epoch_secs, 1_700_000_000);
        assert_eq!(got.last_launched_at, 1_700_000_050);
        assert_eq!(got.title, "report.docx", "the scanner still owns the metadata");
    };

    upsert_item(&db, &scanned).unwrap();
    assert_counters_survived("single-row upsert");

    // The USN delta writes in batches, through its own statement use.
    upsert_items(&db, std::slice::from_ref(&scanned)).unwrap();
    assert_counters_survived("batched upsert");

    // A real launch still advances them, and rewritten metadata still lands.
    let relaunched = SearchItem::new(id, "file", "report-final.docx", path)
        .with_usage(12, 1_700_000_900)
        .with_launch_usage(7, 1_700_000_900);
    upsert_item(&db, &relaunched).unwrap();
    let got = get_item(&db, id).unwrap().unwrap();
    assert_eq!((got.use_count, got.launch_count), (12, 7));
    assert_eq!(got.title, "report-final.docx");
    assert_eq!(got.last_launched_at, 1_700_000_900);

    // The same rule in Rust, for callers that also publish what they write.
    let mut incoming = SearchItem::new(id, "file", "report-final.docx", path).with_usage(0, 0);
    merge_user_usage(&got, &mut incoming);
    assert_eq!(incoming.use_count, 12);
    assert_eq!(incoming.launch_count, 7);
    assert_eq!(incoming.last_accessed_epoch_secs, 1_700_000_900);
    assert_eq!(incoming.last_launched_at, 1_700_000_900);
}
