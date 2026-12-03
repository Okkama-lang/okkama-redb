//! The redb side of okkama-redb, with no Okkama SDK code: databases opened
//! with [`Db::open`], typed tables ([`Spec`]: a name and the [`Kind`] of its
//! keys and values), read and write transactions ([`Txn`]), cursors that read
//! a key range in bounded batches ([`Cursor`]), and errors with stable codes
//! ([`Error`]). The native crate only translates arguments.

mod datum;
mod db;
mod error;

pub use datum::{Datum, Kind, Spec};
pub use db::{Batch, Counters, Cursor, Db, Durability, Options, Outcome, Txn};
pub use error::{Error, code};
