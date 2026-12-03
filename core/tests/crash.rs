//! Crash consistency: a child process (this test binary, re-run as
//! `child_writer`) commits transactions in a loop and reports each durable
//! commit on stdout; the parent kills it with SIGKILL mid-write, reopens the
//! file and checks that every reported commit is there, whole, and that no
//! transaction is there in part.

use okkama_redb_core::{Db, Durability, Kind, Options, Spec, code};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const KEYS_PER_TXN: i64 = 20;
const CHILD_DB: &str = "OKKAMA_REDB_CRASH_DB";
const CHILD_MODE: &str = "OKKAMA_REDB_CRASH_MODE";

fn never() -> bool {
    false
}

fn rows() -> Spec {
    Spec::new("rows", Kind::Int, Kind::Bytes).unwrap()
}

fn meta() -> Spec {
    Spec::new("meta", Kind::Text, Kind::Int).unwrap()
}

fn int(value: i64) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

/// The child: commits forever until killed. Mode "durable" commits every
/// transaction with Immediate durability; "mixed" commits nine of ten with
/// durability None and reports only the Immediate ones.
#[test]
fn child_writer() {
    let Ok(path) = std::env::var(CHILD_DB) else { return };
    let mixed = std::env::var(CHILD_MODE).as_deref() == Ok("mixed");
    let db = Db::open(Path::new(&path), &Options::default(), &never).unwrap();
    let mut out = std::io::stdout().lock();
    for txn_no in 1i64.. {
        let durable = !mixed || txn_no % 10 == 0;
        let durability = if durable { Durability::Immediate } else { Durability::None };
        let txn = db.try_begin_write(durability).unwrap().unwrap();
        for j in 0..KEYS_PER_TXN {
            // 2 KiB values, so that a commit writes several pages.
            txn.put(&rows(), &int(txn_no * 100 + j), &vec![(txn_no % 251) as u8; 2048]).unwrap();
        }
        txn.put(&meta(), b"last", &int(txn_no)).unwrap();
        txn.commit().unwrap();
        if durable {
            writeln!(out, "committed {txn_no}").unwrap();
            out.flush().unwrap();
        }
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs the child on a fresh file until it reported `commits` durable
/// commits, kills it, and returns the file and the last reported commit.
fn crash(name: &str, mode: &str, commits: i64) -> (Dir, PathBuf, i64) {
    let dir = Dir(std::env::temp_dir().join(format!("okkama-redb-crash-{name}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("crash.redb");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["child_writer", "--exact", "--nocapture", "--test-threads", "1"])
        .env(CHILD_DB, &file)
        .env(CHILD_MODE, mode)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut acknowledged = 0;
    while acknowledged < commits {
        let line = lines.next().expect("the child stopped early").unwrap();
        if let Some(number) = line.strip_prefix("committed ") {
            acknowledged = number.parse().unwrap();
        }
    }
    // SIGKILL on Unix: no destructor, no close, possibly mid-commit.
    child.kill().unwrap();
    child.wait().unwrap();
    (dir, file, acknowledged)
}

/// Checks the reopened file: the last commit is at least `acknowledged`,
/// every transaction up to it is whole, none after it is there.
fn verify(db: &Db, acknowledged: i64) -> i64 {
    let read = db.begin_read().unwrap();
    let last = i64::from_be_bytes(read.get(&meta(), b"last").unwrap().unwrap().try_into().unwrap());
    assert!(last >= acknowledged, "commit {acknowledged} was reported durable, the file ends at {last}");
    for txn_no in 1..=last + 2 {
        for j in 0..KEYS_PER_TXN {
            let value = read.get(&rows(), &int(txn_no * 100 + j)).unwrap();
            if txn_no <= last {
                assert_eq!(value, Some(vec![(txn_no % 251) as u8; 2048]), "transaction {txn_no} is not whole");
            } else {
                assert_eq!(value, None, "transaction {txn_no} is there in part");
            }
        }
    }
    assert_eq!(read.len(&rows()).unwrap(), (last * KEYS_PER_TXN) as u64);
    last
}

#[test]
fn durable_commits_survive_a_kill() {
    let (_dir, file, acknowledged) = crash("durable", "durable", 40);
    let db = Db::open(&file, &Options::default(), &never).unwrap();
    verify(&db, acknowledged);
    drop(db);
    assert!(Db::open(&file, &Options::default(), &never).unwrap().check_integrity().unwrap());
}

#[test]
fn non_durable_commits_are_lost_whole_or_kept_whole() {
    let (_dir, file, acknowledged) = crash("mixed", "mixed", 50);
    let db = Db::open(&file, &Options::default(), &never).unwrap();
    verify(&db, acknowledged);
}

#[test]
fn a_repair_can_be_cancelled_and_resumed() {
    let (_dir, file, acknowledged) = crash("repair", "durable", 30);
    // The first look (before the open) says go on, the watcher's says stop:
    // the repair that the kill made necessary is abandoned.
    let looks = AtomicUsize::new(0);
    let stop = || looks.fetch_add(1, Ordering::SeqCst) >= 1;
    let err = Db::open(&file, &Options::default(), &stop).unwrap_err();
    assert_eq!(err.code(), code::CANCELLED, "{err}");
    // The file was left as it was; the next open repairs it.
    let db = Db::open(&file, &Options::default(), &never).unwrap();
    verify(&db, acknowledged);
}
