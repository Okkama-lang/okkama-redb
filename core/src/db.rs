//! Databases, transactions and cursors.
//!
//! A [`Db`] is one open redb file. Transactions are [`Txn`]s: any number of
//! read transactions, each a snapshot (MVCC), and at most one write
//! transaction at a time. A [`Cursor`] reads a key range of one transaction in
//! batches; it keeps no position of its own, the caller passes the last key it
//! received, so a batch that never reached the caller is read again rather
//! than skipped.

use crate::datum::{Datum, Kind, Spec, TableOp, dispatch};
use crate::error::{Error, code};
use redb::{
    Builder, CompactionMode, Database, ReadOnlyDatabase, ReadTransaction, ReadableDatabase, ReadableTable,
    TableDefinition, TableError, TableHandle, WriteTransaction,
};
use std::cmp::Ordering as Order;
use std::ops::Bound;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

/// How a database is opened.
#[derive(Debug, Clone)]
pub struct Options {
    /// Open an existing file for reading only. Several processes may read a
    /// file at once, but not while one has it open for writing.
    pub read_only: bool,
    /// Create the file when it does not exist (ignored when read-only).
    pub create: bool,
    /// The page cache, in bytes; redb's default when none.
    pub cache_bytes: Option<usize>,
    /// Verify every page's checksum at open: a damaged file fails with
    /// `corrupted` instead of being trusted. Reads the whole file.
    pub check_integrity: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { read_only: false, create: true, cache_bytes: None, check_integrity: false }
    }
}

/// How a write transaction's commit reaches the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// Durable when commit returns (one fsync; the default).
    Immediate,
    /// Durable when commit returns, written in two phases with two fsyncs:
    /// the commit slot is synced before it is made current.
    TwoPhase,
    /// Visible to later transactions of this process at once, durable only
    /// once a later Immediate commit returns. A crash loses it, never half of
    /// it.
    None,
}

/// How a transaction ended, or that it has not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Open = 0,
    /// Committed: visible to later transactions and, by its durability, on disk.
    Committed = 1,
    /// Aborted, or a read transaction closed: nothing it wrote remains.
    Aborted = 2,
    /// The commit found the transaction poisoned and rolled it back.
    RolledBack = 3,
    /// The commit failed part way: its changes were applied fully or not at
    /// all, and may already be durable.
    Unknown = 4,
}

/// Live handles of one database, for tests and for leak checks.
#[derive(Debug, Default)]
pub struct Counters {
    transactions: AtomicI64,
    cursors: AtomicI64,
}

impl Counters {
    /// Transactions (read or write) not yet dropped.
    pub fn transactions(&self) -> i64 {
        self.transactions.load(Ordering::SeqCst)
    }

    /// Cursors not yet dropped.
    pub fn cursors(&self) -> i64 {
        self.cursors.load(Ordering::SeqCst)
    }
}

enum Handle {
    Writable(Database),
    ReadOnly(ReadOnlyDatabase),
}

/// One open database file.
pub struct Db {
    handle: RwLock<Option<Handle>>,
    counters: Arc<Counters>,
    read_only: bool,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db").field("read_only", &self.read_only).finish_non_exhaustive()
    }
}

fn closed() -> Error {
    Error::new(code::CLOSED, "the database is closed")
}

impl Db {
    /// Opens path. stop is polled while redb repairs a file that was not
    /// closed cleanly; when it turns true the repair is abandoned (the file is
    /// left as it was) and the open fails with `cancelled`.
    pub fn open(path: &Path, options: &Options, stop: &(dyn Fn() -> bool + Sync)) -> Result<Db, Error> {
        if stop() {
            return Err(Error::new(code::CANCELLED, "the open was cancelled"));
        }
        let abandon = Arc::new(AtomicBool::new(false));
        let mut builder = Builder::new();
        if let Some(bytes) = options.cache_bytes {
            builder.set_cache_size(bytes);
        }
        builder.set_check_integrity_on_open(options.check_integrity);
        let flag = abandon.clone();
        builder.set_repair_callback(move |session| {
            if flag.load(Ordering::SeqCst) {
                session.abort();
            }
        });
        let done = AtomicBool::new(false);
        // redb's repair callback must be 'static, and stop is only lent for
        // the call: a scoped watcher copies it into the flag, and is joined
        // before open returns. The open starts after the watcher's first look.
        let (looked, first_look) = std::sync::mpsc::channel::<()>();
        let opened = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut looked = Some(looked);
                while !done.load(Ordering::SeqCst) {
                    if stop() {
                        abandon.store(true, Ordering::SeqCst);
                        return;
                    }
                    if let Some(looked) = looked.take() {
                        let _ = looked.send(());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            // Returns when the watcher looked once, or gave up at once.
            let _ = first_look.recv();
            let opened = if options.read_only {
                builder.open_read_only(path).map(Handle::ReadOnly)
            } else if options.create {
                builder.create(path).map(Handle::Writable)
            } else {
                builder.open(path).map(Handle::Writable)
            };
            done.store(true, Ordering::SeqCst);
            opened
        });
        let handle = opened.map_err(|error| match error {
            redb::DatabaseError::RepairAborted => Error::new(code::CANCELLED, "the open was cancelled while repairing"),
            other => Error::from(other),
        })?;
        Ok(Db {
            handle: RwLock::new(Some(handle)),
            counters: Arc::new(Counters::default()),
            read_only: options.read_only,
        })
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn is_closed(&self) -> bool {
        self.handle.read().unwrap_or_else(|e| e.into_inner()).is_none()
    }

    fn txn(&self, state: TxnState) -> Txn {
        self.counters.transactions.fetch_add(1, Ordering::SeqCst);
        Txn { state: Mutex::new(state), counters: self.counters.clone() }
    }

    /// A read transaction: a snapshot of the last commit.
    pub fn begin_read(&self) -> Result<Txn, Error> {
        let guard = self.handle.read().unwrap_or_else(|e| e.into_inner());
        let read = match guard.as_ref().ok_or_else(closed)? {
            Handle::Writable(db) => db.begin_read()?,
            Handle::ReadOnly(db) => db.begin_read()?,
        };
        Ok(self.txn(TxnState::Read(read)))
    }

    /// The write transaction, or none while another one is alive. Never
    /// waits: the Okkama wrapper retries until its lock timeout, so a waiting
    /// writer holds no thread.
    pub fn try_begin_write(&self, durability: Durability) -> Result<Option<Txn>, Error> {
        let guard = self.handle.read().unwrap_or_else(|e| e.into_inner());
        let db = match guard.as_ref().ok_or_else(closed)? {
            Handle::Writable(db) => db,
            Handle::ReadOnly(_) => return Err(Error::new(code::READ_ONLY, "the database is open read-only")),
        };
        let mut write = match db.try_begin_write() {
            Ok(write) => write,
            Err(redb::TransactionError::WouldBlock) => return Ok(None),
            Err(other) => return Err(other.into()),
        };
        match durability {
            Durability::Immediate => {}
            Durability::TwoPhase => write.set_two_phase_commit(true),
            Durability::None => write.set_durability(redb::Durability::None)?,
        }
        Ok(Some(self.txn(TxnState::Write(Box::new(write)))))
    }

    /// Closes the file: later transactions fail with `closed`, and read
    /// transactions still alive fail with `closed` at their next read. A
    /// live write transaction keeps the file open until it ends; then the
    /// answer is false. Closing twice is allowed.
    pub fn close(&self) -> Result<bool, Error> {
        let taken = self.handle.write().unwrap_or_else(|e| e.into_inner()).take();
        match taken {
            None => Ok(true),
            Some(Handle::ReadOnly(db)) => db.close().map(|()| true).map_err(Error::from),
            Some(Handle::Writable(db)) => match db.close() {
                Ok(()) => Ok(true),
                Err(redb::DatabaseError::TransactionInProgress) => Ok(false),
                Err(other) => Err(other.into()),
            },
        }
    }

    fn exclusive<T>(&self, work: impl FnOnce(&mut Database) -> Result<T, Error>) -> Result<T, Error> {
        let mut guard = self.handle.write().unwrap_or_else(|e| e.into_inner());
        match guard.as_mut().ok_or_else(closed)? {
            Handle::Writable(db) => work(db),
            Handle::ReadOnly(_) => Err(Error::new(code::READ_ONLY, "the database is open read-only")),
        }
    }

    /// Compacts the file; false when nothing was left to compact. `in_use`
    /// while any transaction or cursor of this database is alive.
    pub fn compact(&self, maximum: bool) -> Result<bool, Error> {
        let mode = if maximum { CompactionMode::Maximum } else { CompactionMode::Balanced };
        self.exclusive(|db| db.compact(mode).map_err(Error::from))
    }

    /// Verifies every page's checksum; false when the file had to be
    /// repaired. `in_use` while any transaction is alive.
    pub fn check_integrity(&self) -> Result<bool, Error> {
        self.exclusive(|db| db.check_integrity().map_err(Error::from))
    }
}

/// Entries as encoded keys and values, in the order read.
pub type Batch = Vec<(Vec<u8>, Vec<u8>)>;

enum TxnState {
    Read(ReadTransaction),
    // Boxed: a write transaction is far larger than the other states.
    Write(Box<WriteTransaction>),
    Done(Outcome),
}

/// A read or write transaction.
pub struct Txn {
    state: Mutex<TxnState>,
    counters: Arc<Counters>,
}

impl std::fmt::Debug for Txn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Txn").field("outcome", &self.outcome()).finish_non_exhaustive()
    }
}

impl Drop for Txn {
    fn drop(&mut self) {
        // Dropping a live write transaction aborts it (redb).
        self.counters.transactions.fetch_sub(1, Ordering::SeqCst);
    }
}

fn ended() -> Error {
    Error::new(code::ENDED, "the transaction has ended")
}

fn read_only_txn() -> Error {
    Error::new(code::READ_ONLY, "a read transaction cannot write")
}

impl Txn {
    fn lock(&self) -> MutexGuard<'_, TxnState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn live(&self) -> Result<MutexGuard<'_, TxnState>, Error> {
        let guard = self.lock();
        if matches!(*guard, TxnState::Done(_)) { Err(ended()) } else { Ok(guard) }
    }

    /// Whether and how it ended.
    pub fn outcome(&self) -> Outcome {
        match *self.lock() {
            TxnState::Done(outcome) => outcome,
            _ => Outcome::Open,
        }
    }

    pub fn is_write(&self) -> bool {
        matches!(*self.lock(), TxnState::Write(_))
    }

    /// The value under key; none when there is none. A read transaction
    /// sees a table that was never created as empty.
    pub fn get(&self, spec: &Spec, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let state = self.live()?;
        dispatch(spec, Get { state: &state, key })
    }

    /// Stores value under key; true when it replaced a value.
    pub fn put(&self, spec: &Spec, key: &[u8], value: &[u8]) -> Result<bool, Error> {
        let state = self.live()?;
        dispatch(spec, Put { state: &state, key, value })
    }

    /// Removes key; true when it was there.
    pub fn delete(&self, spec: &Spec, key: &[u8]) -> Result<bool, Error> {
        let state = self.live()?;
        dispatch(spec, Delete { state: &state, key })
    }

    /// The number of entries.
    pub fn len(&self, spec: &Spec) -> Result<u64, Error> {
        let state = self.live()?;
        dispatch(spec, Len { state: &state })
    }

    /// Removes the table and everything in it; true when it existed.
    pub fn delete_table(&self, spec: &Spec) -> Result<bool, Error> {
        let state = self.live()?;
        dispatch(spec, DeleteTable { state: &state })
    }

    /// The names of the tables, in name order.
    pub fn tables(&self) -> Result<Vec<String>, Error> {
        let state = self.live()?;
        let mut names: Vec<String> = match &*state {
            TxnState::Read(t) => t.list_tables()?.map(|h| h.name().to_owned()).collect(),
            TxnState::Write(t) => t.list_tables()?.map(|h| h.name().to_owned()).collect(),
            TxnState::Done(_) => return Err(ended()),
        };
        names.sort();
        Ok(names)
    }

    /// Up to max_items entries (and about max_bytes of keys and values, but
    /// at least one entry) of spec within lower..upper, in key order or, with
    /// reverse, backwards, starting after `after` when given. An empty batch
    /// is the end. stop ends a batch early.
    #[allow(clippy::too_many_arguments)]
    pub fn scan(
        &self,
        spec: &Spec,
        lower: &Bound<Vec<u8>>,
        upper: &Bound<Vec<u8>>,
        reverse: bool,
        after: Option<&[u8]>,
        max_items: usize,
        max_bytes: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<Batch, Error> {
        // Resume strictly after the last key handed out.
        let (lower, upper) = match (after, reverse) {
            (None, _) => (lower.clone(), upper.clone()),
            (Some(after), false) => (Bound::Excluded(after.to_vec()), upper.clone()),
            (Some(after), true) => (lower.clone(), Bound::Excluded(after.to_vec())),
        };
        let state = self.live()?;
        dispatch(
            spec,
            Scan {
                state: &state,
                lower: &lower,
                upper: &upper,
                reverse,
                max_items: max_items.max(1),
                max_bytes: max_bytes.max(1),
                stop,
            },
        )
    }

    /// Commits a write transaction. Not interruptible: once started it runs
    /// to its end, and its outcome is kept for [`Self::outcome`] even when
    /// the caller has stopped listening.
    pub fn commit(&self) -> Result<(), Error> {
        let mut state = self.live()?;
        let TxnState::Write(_) = &*state else {
            return Err(Error::invalid("a read transaction has nothing to commit; close it"));
        };
        let TxnState::Write(write) = std::mem::replace(&mut *state, TxnState::Done(Outcome::Unknown)) else {
            unreachable!()
        };
        match (*write).commit() {
            Ok(()) => {
                *state = TxnState::Done(Outcome::Committed);
                Ok(())
            }
            Err(error) => {
                if matches!(error, redb::CommitError::TransactionPoisoned) {
                    *state = TxnState::Done(Outcome::RolledBack);
                }
                Err(error.into())
            }
        }
    }

    /// Aborts a write transaction or closes a read one. Ending an ended
    /// transaction does nothing.
    pub fn end(&self) -> Result<(), Error> {
        let mut state = self.lock();
        match std::mem::replace(&mut *state, TxnState::Done(Outcome::Aborted)) {
            TxnState::Write(write) => (*write).abort().map_err(Error::from),
            TxnState::Read(read) => {
                drop(read);
                Ok(())
            }
            TxnState::Done(outcome) => {
                *state = TxnState::Done(outcome);
                Ok(())
            }
        }
    }
}

/// A key range of one transaction, read in batches.
pub struct Cursor {
    txn: Arc<Txn>,
    spec: Spec,
    lower: Bound<Vec<u8>>,
    upper: Bound<Vec<u8>>,
    reverse: bool,
    counters: Arc<Counters>,
}

impl std::fmt::Debug for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cursor").field("table", &self.spec.name).field("reverse", &self.reverse).finish_non_exhaustive()
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        self.counters.cursors.fetch_sub(1, Ordering::SeqCst);
    }
}

fn check_bound(kind: Kind, bound: &Bound<Vec<u8>>) -> Result<(), Error> {
    match bound {
        Bound::Included(raw) | Bound::Excluded(raw) => kind.check(raw),
        Bound::Unbounded => Ok(()),
    }
}

impl Cursor {
    /// A cursor over spec in txn; it keeps txn alive until dropped.
    pub fn new(
        txn: Arc<Txn>,
        spec: Spec,
        lower: Bound<Vec<u8>>,
        upper: Bound<Vec<u8>>,
        reverse: bool,
    ) -> Result<Cursor, Error> {
        check_bound(spec.key, &lower)?;
        check_bound(spec.key, &upper)?;
        let counters = txn.counters.clone();
        counters.cursors.fetch_add(1, Ordering::SeqCst);
        Ok(Cursor { txn, spec, lower, upper, reverse, counters })
    }

    /// The next batch after `after` (the last key the caller received; none
    /// for the first batch). Empty at the end.
    pub fn next(
        &self,
        after: Option<&[u8]>,
        max_items: usize,
        max_bytes: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<Batch, Error> {
        if let Some(after) = after {
            self.spec.key.check(after)?;
        }
        self.txn.scan(&self.spec, &self.lower, &self.upper, self.reverse, after, max_items, max_bytes, stop)
    }
}

// The table operations, one per redb type pair (see datum::dispatch).

fn definition<K: Datum, V: Datum>(spec: &Spec) -> TableDefinition<'_, K, V> {
    TableDefinition::new(&spec.name)
}

/// Runs read on the table as a read or a write transaction sees it; a read
/// transaction sees a missing table as `missing`.
fn with_table<K: Datum, V: Datum, T>(
    state: &TxnState,
    spec: &Spec,
    missing: T,
    read: impl FnOnce(&dyn ReadableTableDyn<K, V>) -> Result<T, Error>,
) -> Result<T, Error> {
    match state {
        TxnState::Read(txn) => match txn.open_table(definition::<K, V>(spec)) {
            Ok(table) => read(&table),
            Err(TableError::TableDoesNotExist(_)) => Ok(missing),
            Err(error) => Err(error.into()),
        },
        TxnState::Write(txn) => {
            let table = txn.open_table(definition::<K, V>(spec))?;
            read(&table)
        }
        TxnState::Done(_) => Err(ended()),
    }
}

/// The part of redb's ReadableTable that the operations use, object-safe so
/// that read and write tables share one code path.
trait ReadableTableDyn<K: Datum, V: Datum> {
    fn get_encoded(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error>;
    fn len_entries(&self) -> Result<u64, Error>;
    #[allow(clippy::too_many_arguments)]
    fn scan_encoded(
        &self,
        lower: &Bound<Vec<u8>>,
        upper: &Bound<Vec<u8>>,
        reverse: bool,
        max_items: usize,
        max_bytes: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<Batch, Error>;
}

fn decoded<K: Datum>(bound: &Bound<Vec<u8>>) -> Result<Bound<K::SelfType<'_>>, Error> {
    Ok(match bound {
        Bound::Included(raw) => Bound::Included(K::decode(raw)?),
        Bound::Excluded(raw) => Bound::Excluded(K::decode(raw)?),
        Bound::Unbounded => Bound::Unbounded,
    })
}

/// Whether lower..upper holds no key at all (redb, like BTreeMap, must not be
/// asked for an inverted range).
fn empty_range<K: Datum>(lower: &Bound<K::SelfType<'_>>, upper: &Bound<K::SelfType<'_>>) -> bool {
    let (lo, lo_open) = match lower {
        Bound::Included(k) => (k, false),
        Bound::Excluded(k) => (k, true),
        Bound::Unbounded => return false,
    };
    let (hi, hi_open) = match upper {
        Bound::Included(k) => (k, false),
        Bound::Excluded(k) => (k, true),
        Bound::Unbounded => return false,
    };
    match K::compare(K::as_bytes(lo).as_ref(), K::as_bytes(hi).as_ref()) {
        Order::Greater => true,
        Order::Equal => lo_open || hi_open,
        Order::Less => false,
    }
}

impl<K: Datum, V: Datum, T: ReadableTable<K, V>> ReadableTableDyn<K, V> for T {
    fn get_encoded(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let key = K::decode(key)?;
        Ok(self.get(key)?.map(|guard| V::encode(guard.value())))
    }

    fn len_entries(&self) -> Result<u64, Error> {
        Ok(self.len()?)
    }

    fn scan_encoded(
        &self,
        lower: &Bound<Vec<u8>>,
        upper: &Bound<Vec<u8>>,
        reverse: bool,
        max_items: usize,
        max_bytes: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<Batch, Error> {
        let lower = decoded::<K>(lower)?;
        let upper = decoded::<K>(upper)?;
        let mut batch = Vec::new();
        if empty_range::<K>(&lower, &upper) {
            return Ok(batch);
        }
        let range = self.range((lower, upper))?;
        let entries: Box<dyn Iterator<Item = _>> = if reverse { Box::new(range.rev()) } else { Box::new(range) };
        let mut bytes = 0usize;
        for entry in entries {
            let (key, value) = entry?;
            let key = K::encode(key.value());
            let value = V::encode(value.value());
            bytes = bytes.saturating_add(key.len() + value.len());
            batch.push((key, value));
            if batch.len() >= max_items || bytes >= max_bytes || stop() {
                break;
            }
        }
        Ok(batch)
    }
}

struct Get<'a> {
    state: &'a TxnState,
    key: &'a [u8],
}

impl TableOp for Get<'_> {
    type Output = Option<Vec<u8>>;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<Self::Output, Error> {
        K::decode(self.key)?;
        with_table::<K, V, _>(self.state, spec, None, |table| table.get_encoded(self.key))
    }
}

struct Len<'a> {
    state: &'a TxnState,
}

impl TableOp for Len<'_> {
    type Output = u64;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<u64, Error> {
        with_table::<K, V, _>(self.state, spec, 0, |table| table.len_entries())
    }
}

struct Scan<'a> {
    state: &'a TxnState,
    lower: &'a Bound<Vec<u8>>,
    upper: &'a Bound<Vec<u8>>,
    reverse: bool,
    max_items: usize,
    max_bytes: usize,
    stop: &'a dyn Fn() -> bool,
}

impl TableOp for Scan<'_> {
    type Output = Batch;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<Self::Output, Error> {
        with_table::<K, V, _>(self.state, spec, Vec::new(), |table| {
            table.scan_encoded(self.lower, self.upper, self.reverse, self.max_items, self.max_bytes, self.stop)
        })
    }
}

fn writer(state: &TxnState) -> Result<&WriteTransaction, Error> {
    match state {
        TxnState::Write(txn) => Ok(txn),
        TxnState::Read(_) => Err(read_only_txn()),
        TxnState::Done(_) => Err(ended()),
    }
}

struct Put<'a> {
    state: &'a TxnState,
    key: &'a [u8],
    value: &'a [u8],
}

impl TableOp for Put<'_> {
    type Output = bool;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<bool, Error> {
        let txn = writer(self.state)?;
        let key = K::decode(self.key)?;
        let value = V::decode(self.value)?;
        let mut table = txn.open_table(definition::<K, V>(spec))?;
        let replaced = table.insert(key, value)?.is_some();
        Ok(replaced)
    }
}

struct Delete<'a> {
    state: &'a TxnState,
    key: &'a [u8],
}

impl TableOp for Delete<'_> {
    type Output = bool;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<bool, Error> {
        let txn = writer(self.state)?;
        let key = K::decode(self.key)?;
        let mut table = txn.open_table(definition::<K, V>(spec))?;
        let removed = table.remove(key)?.is_some();
        Ok(removed)
    }
}

struct DeleteTable<'a> {
    state: &'a TxnState,
}

impl TableOp for DeleteTable<'_> {
    type Output = bool;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<bool, Error> {
        let txn = writer(self.state)?;
        Ok(txn.delete_table(definition::<K, V>(spec))?)
    }
}
