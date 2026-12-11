//! `redb/native`: the ABI-1 surface of okkama-redb.
//!
//! Everything that may touch the file is `#[native(blocking)]`: it runs on
//! Okkama's blocking pool, never on the VM thread. The functions only
//! translate arguments into `okkama_redb_core` calls and core errors into
//! `Failure { code, message }`; the Okkama wrapper (`src/redb.ok`) turns those
//! into `RedbError`.
//!
//! Argument conventions: a table is its name and the kinds of its keys and
//! values (0 bytes, 1 int, 2 text); every key and value is `@byte` (an int as
//! 8 bytes big-endian, text as UTF-8). A range bound is a mode (0 unbounded,
//! 1 included, 2 excluded) and a key. A batch of entries comes back flattened:
//! key, value, key, value, ...
//!
//! Cancellation (#1257, #1290). `open` passes the flag to redb's repair, and
//! `next` ends its batch early; commit is never interrupted. Results discarded
//! after a cancellation lose nothing: a cursor keeps no position (the wrapper
//! passes the last key it received), an unreturned transaction is dropped,
//! which aborts it, and a commit's outcome stays readable with `outcome`.

use okkama_ext::{Cancel, Failure, Shared, extension, native, state};
use okkama_redb_core::{Cursor, Db, Durability, Error, Kind, Options, Outcome, Spec, Txn};
use std::ops::Bound;
use std::path::Path;
use std::sync::Arc;

/// One open database file.
#[state(shared)]
pub struct Database(Db);

/// A read or write transaction; cursors share it.
#[state(shared)]
pub struct Transaction(Arc<Txn>);

/// A key range of one transaction, read in batches.
#[state(shared)]
pub struct Range(Cursor);

fn fail(error: Error) -> Failure {
    Failure::new(error.code(), error.message())
}

fn invalid(message: &str) -> Failure {
    Failure::new("invalid_argument", message)
}

fn spec(table: &str, key_kind: i64, value_kind: i64) -> Result<Spec, Failure> {
    let key = Kind::from_code(key_kind).map_err(fail)?;
    let value = Kind::from_code(value_kind).map_err(fail)?;
    Spec::new(table, key, value).map_err(fail)
}

fn bound(mode: i64, key: Vec<u8>) -> Result<Bound<Vec<u8>>, Failure> {
    match mode {
        0 => Ok(Bound::Unbounded),
        1 => Ok(Bound::Included(key)),
        2 => Ok(Bound::Excluded(key)),
        _ => Err(invalid("unknown bound mode")),
    }
}

fn size(value: i64, what: &str) -> Result<usize, Failure> {
    usize::try_from(value).ok().filter(|v| *v > 0).ok_or_else(|| invalid(&format!("{what} must be positive")))
}

/// Opens (or with create makes) the file at path. cache_bytes 0 keeps redb's
/// default. Failures: not_found, already_open, corrupted, upgrade_required,
/// io, cancelled (while repairing after a crash).
#[native(blocking)]
fn open(
    path: &str,
    read_only: bool,
    create: bool,
    cache_bytes: i64,
    check_integrity: bool,
    cancel: &Cancel,
) -> Result<Database, Failure> {
    let cache_bytes = match cache_bytes {
        0 => None,
        n => Some(size(n, "cache_bytes")?),
    };
    let options = Options { read_only, create, cache_bytes, check_integrity };
    Db::open(Path::new(path), &options, &|| cancel.requested()).map(Database).map_err(fail)
}

/// A read transaction: a snapshot of the last commit.
#[native(blocking)]
fn begin_read(db: Shared<Database>) -> Result<Transaction, Failure> {
    db.0.begin_read().map(|txn| Transaction(Arc::new(txn))).map_err(fail)
}

/// The write transaction (durability 0 immediate, 1 two-phase, 2 none), or
/// none while another one is alive; never waits.
#[native(blocking)]
fn try_begin_write(db: Shared<Database>, durability: i64) -> Result<Option<Transaction>, Failure> {
    let durability = match durability {
        0 => Durability::Immediate,
        1 => Durability::TwoPhase,
        2 => Durability::None,
        _ => return Err(invalid("unknown durability")),
    };
    db.0.try_begin_write(durability).map(|txn| txn.map(|txn| Transaction(Arc::new(txn)))).map_err(fail)
}

/// The value under key, or none.
#[native(blocking)]
fn get(
    txn: Shared<Transaction>,
    table: &str,
    key_kind: i64,
    value_kind: i64,
    key: Vec<u8>,
) -> Result<Option<Vec<u8>>, Failure> {
    txn.0.get(&spec(table, key_kind, value_kind)?, &key).map_err(fail)
}

/// Stores value under key; true when it replaced one.
#[native(blocking)]
fn put(
    txn: Shared<Transaction>,
    table: &str,
    key_kind: i64,
    value_kind: i64,
    key: Vec<u8>,
    value: Vec<u8>,
) -> Result<bool, Failure> {
    txn.0.put(&spec(table, key_kind, value_kind)?, &key, &value).map_err(fail)
}

/// Removes key; true when it was there.
#[native(blocking)]
fn delete(
    txn: Shared<Transaction>,
    table: &str,
    key_kind: i64,
    value_kind: i64,
    key: Vec<u8>,
) -> Result<bool, Failure> {
    txn.0.delete(&spec(table, key_kind, value_kind)?, &key).map_err(fail)
}

/// The number of entries.
#[native(blocking)]
fn count(txn: Shared<Transaction>, table: &str, key_kind: i64, value_kind: i64) -> Result<i64, Failure> {
    let n = txn.0.len(&spec(table, key_kind, value_kind)?).map_err(fail)?;
    Ok(i64::try_from(n).unwrap_or(i64::MAX))
}

/// Removes the table and its entries; true when it existed.
#[native(blocking)]
fn delete_table(txn: Shared<Transaction>, table: &str, key_kind: i64, value_kind: i64) -> Result<bool, Failure> {
    txn.0.delete_table(&spec(table, key_kind, value_kind)?).map_err(fail)
}

/// The table names, sorted.
#[native(blocking)]
fn tables(txn: Shared<Transaction>) -> Result<Vec<String>, Failure> {
    txn.0.tables().map_err(fail)
}

/// A cursor over table in txn between two bounds; nothing is read yet.
#[allow(clippy::too_many_arguments)]
#[native]
fn range(
    txn: Shared<Transaction>,
    table: &str,
    key_kind: i64,
    value_kind: i64,
    lower_mode: i64,
    lower: Vec<u8>,
    upper_mode: i64,
    upper: Vec<u8>,
    reverse: bool,
) -> Result<Range, Failure> {
    let spec = spec(table, key_kind, value_kind)?;
    let (lower, upper) = (bound(lower_mode, lower)?, bound(upper_mode, upper)?);
    Cursor::new(txn.0.clone(), spec, lower, upper, reverse).map(Range).map_err(fail)
}

/// The next batch after the key `after` (none at first): at most max_items
/// entries and about max_bytes, at least one; empty at the end.
#[native(blocking)]
fn next(
    cursor: Shared<Range>,
    after: Option<Vec<u8>>,
    max_items: i64,
    max_bytes: i64,
    cancel: &Cancel,
) -> Result<Vec<Vec<u8>>, Failure> {
    let (items, bytes) = (size(max_items, "batch")?, size(max_bytes, "batch_bytes")?);
    let entries = cursor.0.next(after.as_deref(), items, bytes, &|| cancel.requested()).map_err(fail)?;
    let mut flat = Vec::with_capacity(entries.len() * 2);
    for (key, value) in entries {
        flat.push(key);
        flat.push(value);
    }
    Ok(flat)
}

/// Commits. Runs to its end even when cancelled; outcome tells how it ended.
#[native(blocking)]
fn commit(txn: Shared<Transaction>) -> Result<(), Failure> {
    txn.0.commit().map_err(fail)
}

/// Aborts a write transaction or closes a read one.
#[native(blocking)]
fn end(txn: Shared<Transaction>) -> Result<(), Failure> {
    txn.0.end().map_err(fail)
}

/// 0 open, 1 committed, 2 aborted or closed, 3 rolled back (poisoned),
/// 4 unknown (the commit failed part way).
#[native]
fn outcome(txn: &Transaction) -> i64 {
    match txn.0.outcome() {
        Outcome::Open => 0,
        Outcome::Committed => 1,
        Outcome::Aborted => 2,
        Outcome::RolledBack => 3,
        Outcome::Unknown => 4,
    }
}

/// Whether it is a write transaction.
#[native]
fn writable(txn: &Transaction) -> bool {
    txn.0.is_write()
}

/// Releases the transaction handle; a live one is aborted once no cursor
/// holds it.
#[native(release)]
fn release_transaction(txn: Shared<Transaction>) {
    drop(txn);
}

/// Releases the cursor and its hold on the transaction.
#[native(release)]
fn release_range(cursor: Shared<Range>) {
    drop(cursor);
}

/// Closes the file; false when a live write transaction keeps it open until
/// it ends.
#[native(blocking)]
fn close(db: Shared<Database>) -> Result<bool, Failure> {
    db.0.close().map_err(fail)
}

/// Compacts the file; false when there was nothing to compact.
#[native(blocking)]
fn compact(db: Shared<Database>, maximum: bool) -> Result<bool, Failure> {
    db.0.compact(maximum).map_err(fail)
}

/// Verifies every page's checksum; false when the file had to be repaired.
#[native(blocking)]
fn check_integrity(db: Shared<Database>) -> Result<bool, Failure> {
    db.0.check_integrity().map_err(fail)
}

/// Live transactions and cursors of this database: [transactions, cursors].
#[native]
fn handles(db: &Database) -> Vec<i64> {
    vec![db.0.counters().transactions(), db.0.counters().cursors()]
}

/// Releases the database handle; closes the file if close was not called.
#[native(release)]
fn release_database(db: Shared<Database>) {
    drop(db);
}

extension!(
    "redb/native",
    [
        open,
        begin_read,
        try_begin_write,
        get,
        put,
        delete,
        count,
        delete_table,
        tables,
        range,
        next,
        commit,
        end,
        outcome,
        writable,
        release_transaction,
        release_range,
        close,
        compact,
        check_integrity,
        handles,
        release_database
    ],
    states: [Database, Transaction, Range]
);
