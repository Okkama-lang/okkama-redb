//! The core against real redb files in a temporary directory: typed tables,
//! transactions, isolation, cursors, handles, close and locking.

use okkama_redb_core::{Cursor, Db, Durability, Kind, Options, Outcome, Spec, Txn, code};
use std::ops::Bound;
use std::path::PathBuf;
use std::sync::Arc;

fn never() -> bool {
    false
}

/// A fresh directory under the system's temporary directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let path = std::env::temp_dir().join(format!("okkama-redb-core-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("test.redb")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Dir) -> Db {
    Db::open(&dir.file(), &Options::default(), &never).unwrap()
}

fn write(db: &Db) -> Txn {
    db.try_begin_write(Durability::Immediate).unwrap().expect("the writer slot is free")
}

fn int(value: i64) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

fn text(spec: &str, key: Kind, value: Kind) -> Spec {
    Spec::new(spec, key, value).unwrap()
}

#[test]
fn typed_tables_survive_close_and_reopen() {
    let dir = Dir::new("reopen");
    let names = text("names", Kind::Text, Kind::Bytes);
    let counts = text("counts", Kind::Int, Kind::Int);
    {
        let db = open(&dir);
        let txn = write(&db);
        assert!(!txn.put(&names, b"ada", &[1, 2, 3]).unwrap());
        assert!(txn.put(&names, b"ada", &[4]).unwrap(), "a second put replaces");
        txn.put(&counts, &int(-5), &int(i64::MIN)).unwrap();
        txn.commit().unwrap();
        assert_eq!(txn.outcome(), Outcome::Committed);
        assert!(db.close().unwrap());
    }
    let db = open(&dir);
    let read = db.begin_read().unwrap();
    assert_eq!(read.get(&names, b"ada").unwrap(), Some(vec![4]));
    assert_eq!(read.get(&counts, &int(-5)).unwrap(), Some(int(i64::MIN)));
    assert_eq!(read.tables().unwrap(), vec!["counts".to_owned(), "names".to_owned()]);
    assert_eq!(read.len(&names).unwrap(), 1);
}

#[test]
fn empty_values_are_not_missing_values() {
    let dir = Dir::new("empty");
    let db = open(&dir);
    let blobs = text("blobs", Kind::Bytes, Kind::Bytes);
    let notes = text("notes", Kind::Text, Kind::Text);
    let txn = write(&db);
    txn.put(&blobs, b"", b"").unwrap();
    txn.put(&notes, b"blank", b"").unwrap();
    txn.commit().unwrap();
    let read = db.begin_read().unwrap();
    assert_eq!(read.get(&blobs, b"").unwrap(), Some(Vec::new()), "the empty key holds an empty value");
    assert_eq!(read.get(&blobs, b"x").unwrap(), None);
    assert_eq!(read.get(&notes, b"blank").unwrap(), Some(Vec::new()));
    assert_eq!(read.get(&notes, b"other").unwrap(), None);
    // A table nobody created reads as empty, and is not created by reading.
    let never_made = text("never_made", Kind::Bytes, Kind::Bytes);
    assert_eq!(read.get(&never_made, b"x").unwrap(), None);
    assert_eq!(read.len(&never_made).unwrap(), 0);
    assert!(!read.tables().unwrap().contains(&"never_made".to_owned()));
}

#[test]
fn abort_and_drop_roll_back() {
    let dir = Dir::new("rollback");
    let db = open(&dir);
    let t = text("t", Kind::Text, Kind::Int);
    let txn = write(&db);
    txn.put(&t, b"kept", &int(1)).unwrap();
    txn.commit().unwrap();

    let txn = write(&db);
    txn.put(&t, b"aborted", &int(2)).unwrap();
    txn.delete(&t, b"kept").unwrap();
    assert_eq!(txn.get(&t, b"aborted").unwrap(), Some(int(2)), "a writer sees its own writes");
    txn.end().unwrap();
    assert_eq!(txn.outcome(), Outcome::Aborted);
    assert_eq!(txn.put(&t, b"late", &int(3)).unwrap_err().code(), code::ENDED);
    assert_eq!(txn.commit().unwrap_err().code(), code::ENDED);

    {
        let dropped = write(&db);
        dropped.put(&t, b"dropped", &int(4)).unwrap();
    }
    let read = db.begin_read().unwrap();
    assert_eq!(read.get(&t, b"kept").unwrap(), Some(int(1)));
    assert_eq!(read.get(&t, b"aborted").unwrap(), None);
    assert_eq!(read.get(&t, b"dropped").unwrap(), None);
    assert_eq!(read.put(&t, b"x", &int(0)).unwrap_err().code(), code::READ_ONLY);
}

#[test]
fn readers_keep_their_snapshot_and_one_writer_at_a_time() {
    let dir = Dir::new("mvcc");
    let db = open(&dir);
    let t = text("t", Kind::Int, Kind::Text);
    let txn = write(&db);
    txn.put(&t, &int(1), b"one").unwrap();
    txn.commit().unwrap();

    let before = db.begin_read().unwrap();
    let writer = write(&db);
    assert!(db.try_begin_write(Durability::Immediate).unwrap().is_none(), "a second writer must wait");
    writer.put(&t, &int(1), b"uno").unwrap();
    writer.put(&t, &int(2), b"dos").unwrap();
    let during = db.begin_read().unwrap();
    assert_eq!(during.get(&t, &int(1)).unwrap(), Some(b"one".to_vec()), "uncommitted writes are invisible");
    writer.commit().unwrap();
    let after = db.begin_read().unwrap();
    assert_eq!(before.get(&t, &int(1)).unwrap(), Some(b"one".to_vec()), "an older snapshot is kept");
    assert_eq!(before.get(&t, &int(2)).unwrap(), None);
    assert_eq!(after.get(&t, &int(1)).unwrap(), Some(b"uno".to_vec()));
    assert!(db.try_begin_write(Durability::Immediate).unwrap().is_some(), "the slot is free after commit");
}

#[test]
fn a_table_keeps_its_types() {
    let dir = Dir::new("types");
    let db = open(&dir);
    let txn = write(&db);
    txn.put(&text("t", Kind::Text, Kind::Int), b"a", &int(1)).unwrap();
    txn.commit().unwrap();
    let txn = write(&db);
    let wrong = text("t", Kind::Text, Kind::Text);
    assert_eq!(txn.put(&wrong, b"a", b"x").unwrap_err().code(), code::TYPE_MISMATCH);
    let read = db.begin_read().unwrap();
    assert_eq!(read.get(&wrong, b"a").unwrap_err().code(), code::TYPE_MISMATCH);
    assert_eq!(read.get(&text("t", Kind::Bytes, Kind::Int), b"a").unwrap_err().code(), code::TYPE_MISMATCH);
    // Malformed encodings never reach redb.
    let ints = text("ints", Kind::Int, Kind::Int);
    assert_eq!(txn.put(&ints, &[1, 2], &int(0)).unwrap_err().code(), code::INVALID_ARGUMENT);
    assert_eq!(txn.put(&text("s", Kind::Text, Kind::Text), &[0xff], b"x").unwrap_err().code(), code::INVALID_ARGUMENT);
}

fn collect(cursor: &Cursor, batch: usize) -> Vec<Vec<u8>> {
    let mut keys = Vec::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let entries = cursor.next(after.as_deref(), batch, usize::MAX, &never).unwrap();
        if entries.is_empty() {
            return keys;
        }
        assert!(entries.len() <= batch);
        after = Some(entries.last().unwrap().0.clone());
        keys.extend(entries.into_iter().map(|(k, _)| k));
    }
}

#[test]
fn ranges_follow_key_order_bounds_and_batches() {
    let dir = Dir::new("ranges");
    let db = open(&dir);
    let t = text("t", Kind::Int, Kind::Bytes);
    let txn = write(&db);
    for k in -10..10 {
        txn.put(&t, &int(k), &[k as u8; 3]).unwrap();
    }
    txn.commit().unwrap();
    let read = Arc::new(db.begin_read().unwrap());
    let keys = |lower, upper, reverse, batch| {
        let cursor = Cursor::new(read.clone(), t.clone(), lower, upper, reverse).unwrap();
        collect(&cursor, batch).iter().map(|k| i64::from_be_bytes(k.as_slice().try_into().unwrap())).collect::<Vec<_>>()
    };
    assert_eq!(
        keys(Bound::Unbounded, Bound::Unbounded, false, 7),
        (-10..10).collect::<Vec<_>>(),
        "ints order numerically"
    );
    assert_eq!(keys(Bound::Included(int(-2)), Bound::Excluded(int(3)), false, 2), vec![-2, -1, 0, 1, 2]);
    assert_eq!(keys(Bound::Excluded(int(-2)), Bound::Included(int(3)), true, 1), vec![3, 2, 1, 0, -1]);
    assert_eq!(keys(Bound::Included(int(5)), Bound::Excluded(int(5)), false, 4), Vec::<i64>::new());
    assert_eq!(
        keys(Bound::Included(int(6)), Bound::Included(int(2)), false, 4),
        Vec::<i64>::new(),
        "inverted is empty"
    );
    // The byte budget ends a batch early, but a batch always holds one entry.
    let cursor = Cursor::new(read.clone(), t.clone(), Bound::Unbounded, Bound::Unbounded, false).unwrap();
    assert_eq!(cursor.next(None, 100, 1, &never).unwrap().len(), 1);
    assert_eq!(cursor.next(None, 100, 22, &never).unwrap().len(), 2, "11 bytes an entry");
    let stopped = cursor.next(None, 100, usize::MAX, &|| true).unwrap();
    assert_eq!(stopped.len(), 1, "a stop ends the batch after the entry in hand");
    assert_eq!(
        Cursor::new(read.clone(), t.clone(), Bound::Included(vec![1]), Bound::Unbounded, false).unwrap_err().code(),
        code::INVALID_ARGUMENT
    );
}

#[test]
fn a_write_cursor_sees_the_transactions_own_writes() {
    let dir = Dir::new("writecursor");
    let db = open(&dir);
    let t = text("t", Kind::Text, Kind::Text);
    let txn = Arc::new(write(&db));
    for k in ["a", "b", "c"] {
        txn.put(&t, k.as_bytes(), b"v").unwrap();
    }
    let cursor = Cursor::new(txn.clone(), t.clone(), Bound::Unbounded, Bound::Unbounded, false).unwrap();
    let first = cursor.next(None, 1, usize::MAX, &never).unwrap();
    assert_eq!(first[0].0, b"a");
    txn.delete(&t, b"b").unwrap();
    txn.put(&t, b"bb", b"v").unwrap();
    let rest: Vec<_> = cursor.next(Some(b"a"), 10, usize::MAX, &never).unwrap().into_iter().map(|(k, _)| k).collect();
    assert_eq!(rest, vec![b"bb".to_vec(), b"c".to_vec()]);
}

#[test]
fn dropped_cursors_and_transactions_release_their_handles() {
    let dir = Dir::new("handles");
    let db = open(&dir);
    let t = text("t", Kind::Int, Kind::Int);
    let txn = write(&db);
    for k in 0..1000 {
        txn.put(&t, &int(k), &int(k)).unwrap();
    }
    txn.commit().unwrap();
    drop(txn);
    for _ in 0..200 {
        let read = Arc::new(db.begin_read().unwrap());
        let cursor = Cursor::new(read.clone(), t.clone(), Bound::Unbounded, Bound::Unbounded, false).unwrap();
        assert_eq!(cursor.next(None, 1, usize::MAX, &never).unwrap().len(), 1);
        // Stopped early: the rest is never read.
    }
    assert_eq!((db.counters().transactions(), db.counters().cursors()), (0, 0));
    let read = Arc::new(db.begin_read().unwrap());
    let cursor = Cursor::new(read.clone(), t.clone(), Bound::Unbounded, Bound::Unbounded, false).unwrap();
    drop(read);
    assert_eq!(db.compact(false).unwrap_err().code(), code::IN_USE, "a live cursor holds its snapshot");
    drop(cursor);
    assert_eq!((db.counters().transactions(), db.counters().cursors()), (0, 0));
    db.compact(false).unwrap();
    assert!(db.check_integrity().unwrap());
}

#[test]
fn close_and_reopen_rules() {
    let dir = Dir::new("close");
    let db = open(&dir);
    assert_eq!(
        Db::open(&dir.file(), &Options::default(), &never).unwrap_err().code(),
        code::ALREADY_OPEN,
        "one handle per file"
    );
    let t = text("t", Kind::Bytes, Kind::Bytes);
    let read = db.begin_read().unwrap();
    let txn = write(&db);
    txn.put(&t, b"k", b"v").unwrap();
    assert!(!db.close().unwrap(), "a live writer defers the close");
    assert!(db.is_closed());
    assert_eq!(db.begin_read().unwrap_err().code(), code::CLOSED);
    assert_eq!(db.try_begin_write(Durability::Immediate).unwrap_err().code(), code::CLOSED);
    assert_eq!(Db::open(&dir.file(), &Options::default(), &never).unwrap_err().code(), code::ALREADY_OPEN);
    txn.commit().unwrap();
    // An older reader either fails with closed or answers from what it had
    // loaded (redb); it never sees the later commit.
    assert!(
        matches!(read.get(&t, b"k"), Err(ref e) if e.code() == code::CLOSED) || read.get(&t, b"k").unwrap().is_none()
    );
    assert!(db.close().unwrap(), "closing twice is allowed");
    drop(txn);
    let again = open(&dir);
    assert_eq!(again.begin_read().unwrap().get(&t, b"k").unwrap(), Some(b"v".to_vec()));
}

#[test]
fn read_only_opens() {
    let dir = Dir::new("readonly");
    let missing = Options { read_only: true, ..Options::default() };
    assert_eq!(Db::open(&dir.file(), &missing, &never).unwrap_err().code(), code::NOT_FOUND);
    let no_create = Options { create: false, ..Options::default() };
    assert_eq!(Db::open(&dir.file(), &no_create, &never).unwrap_err().code(), code::NOT_FOUND);
    let t = text("t", Kind::Bytes, Kind::Bytes);
    {
        let db = open(&dir);
        let txn = write(&db);
        txn.put(&t, b"k", b"v").unwrap();
        txn.commit().unwrap();
        assert_eq!(Db::open(&dir.file(), &missing, &never).unwrap_err().code(), code::ALREADY_OPEN);
        db.close().unwrap();
    }
    let first = Db::open(&dir.file(), &missing, &never).unwrap();
    let second = Db::open(&dir.file(), &missing, &never).unwrap();
    assert_eq!(second.begin_read().unwrap().get(&t, b"k").unwrap(), Some(b"v".to_vec()));
    assert_eq!(first.try_begin_write(Durability::Immediate).unwrap_err().code(), code::READ_ONLY);
    assert_eq!(first.compact(false).unwrap_err().code(), code::READ_ONLY);
    assert_eq!(open_err(&dir), code::ALREADY_OPEN, "readers keep writers out");
}

fn open_err(dir: &Dir) -> &'static str {
    Db::open(&dir.file(), &Options::default(), &never).unwrap_err().code()
}

#[test]
fn non_durable_commits_are_visible_at_once() {
    let dir = Dir::new("nondurable");
    let db = open(&dir);
    let t = text("t", Kind::Text, Kind::Text);
    let txn = db.try_begin_write(Durability::None).unwrap().unwrap();
    txn.put(&t, b"k", b"soon").unwrap();
    txn.commit().unwrap();
    assert_eq!(db.begin_read().unwrap().get(&t, b"k").unwrap(), Some(b"soon".to_vec()));
    let txn = db.try_begin_write(Durability::TwoPhase).unwrap().unwrap();
    txn.put(&t, b"k2", b"safe").unwrap();
    txn.commit().unwrap();
    assert_eq!(db.begin_read().unwrap().get(&t, b"k2").unwrap(), Some(b"safe".to_vec()));
}

#[test]
fn a_cancelled_open_never_opens() {
    let dir = Dir::new("cancelopen");
    let err = Db::open(&dir.file(), &Options::default(), &|| true).unwrap_err();
    assert_eq!(err.code(), code::CANCELLED);
    assert!(!dir.file().exists(), "nothing was created");
}

#[test]
fn deleting_a_table() {
    let dir = Dir::new("droptable");
    let db = open(&dir);
    let t = text("t", Kind::Int, Kind::Int);
    let txn = write(&db);
    txn.put(&t, &int(1), &int(1)).unwrap();
    assert!(txn.delete_table(&t).unwrap());
    assert!(!txn.delete_table(&t).unwrap());
    assert!(!txn.delete(&t, &int(1)).unwrap());
    txn.commit().unwrap();
}
