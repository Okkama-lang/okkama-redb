//! Errors with a stable code, which the Okkama wrapper turns into `RedbError`
//! cases. A message never carries a key or a value.

use std::fmt;

/// What went wrong, as a stable code and a message for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    code: &'static str,
    message: String,
}

impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// The stable code: one of the constants of [`code`].
    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(code::INVALID_ARGUMENT, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

/// The codes. Each is a case of `RedbError` in `src/redb.ok`.
pub mod code {
    /// A table name, kind, bound or encoded key or value is malformed.
    pub const INVALID_ARGUMENT: &str = "invalid_argument";
    /// The file does not exist and the open was not allowed to create it.
    pub const NOT_FOUND: &str = "not_found";
    /// Another handle, in this process or another, has the file open.
    pub const ALREADY_OPEN: &str = "already_open";
    /// The database handle was closed.
    pub const CLOSED: &str = "closed";
    /// The transaction was committed, aborted or closed.
    pub const ENDED: &str = "ended";
    /// A write on a database opened read-only.
    pub const READ_ONLY: &str = "read_only";
    /// The table exists with other key or value types.
    pub const TYPE_MISMATCH: &str = "type_mismatch";
    /// A transaction or savepoint is still alive where none may be.
    pub const IN_USE: &str = "in_use";
    /// A key or value larger than redb accepts.
    pub const VALUE_TOO_LARGE: &str = "value_too_large";
    /// The file is damaged.
    pub const CORRUPTED: &str = "corrupted";
    /// The file was written by a redb with another file format.
    pub const UPGRADE_REQUIRED: &str = "upgrade_required";
    /// An input/output error, or an earlier one that latched the database.
    pub const IO: &str = "io";
    /// The transaction was poisoned by an earlier failure and rolled back.
    pub const POISONED: &str = "poisoned";
    /// The commit failed part way: the changes were applied fully or not at
    /// all, and may already be durable. The database refuses writes until it
    /// is reopened.
    pub const COMMIT_FAILED: &str = "commit_failed";
    /// The call was cancelled before it finished (an open that was repairing).
    pub const CANCELLED: &str = "cancelled";
}

impl From<redb::Error> for Error {
    fn from(error: redb::Error) -> Self {
        use redb::Error as E;
        let text = error.to_string();
        let code = match error {
            E::DatabaseAlreadyOpen | E::LockProtocolMismatch => code::ALREADY_OPEN,
            E::DatabaseClosed => code::CLOSED,
            E::TableTypeMismatch(_)
            | E::TableIsMultimap(_)
            | E::TableIsNotMultimap(_)
            | E::TypeDefinitionChanged(_) => code::TYPE_MISMATCH,
            E::TransactionInProgress
            | E::ReadTransactionStillInUse(_)
            | E::PersistentSavepointExists
            | E::EphemeralSavepointExists
            | E::TableAlreadyOpen(_, _) => code::IN_USE,
            E::ValueTooLarge(_) => code::VALUE_TOO_LARGE,
            E::Corrupted(_) => code::CORRUPTED,
            E::UpgradeRequired(_) => code::UPGRADE_REQUIRED,
            E::TransactionPoisoned => code::POISONED,
            E::RepairAborted => code::CANCELLED,
            E::Io(ref io) if io.kind() == std::io::ErrorKind::NotFound => code::NOT_FOUND,
            E::Io(_) | E::Backend(_) | E::PreviousIo | E::Unsupported | E::LockPoisoned(_) => code::IO,
            E::TableDoesNotExist(_) | E::TableExists(_) | E::UnorderedKey => code::INVALID_ARGUMENT,
            E::InvalidSavepoint
            | E::ImmediateDurabilityRequired
            | E::PersistentSavepointModified
            | E::NonDurableCommitUnsupported
            | E::EphemeralSavepointUnsupported => code::INVALID_ARGUMENT,
            // TransactionError::WouldBlock never reaches here: begin_write
            // reports it as "no transaction".
            _ => code::IO,
        };
        Error::new(code, text)
    }
}

macro_rules! via_redb_error {
    ($($t:ty),*) => {$(
        impl From<$t> for Error {
            fn from(error: $t) -> Self {
                Error::from(redb::Error::from(error))
            }
        }
    )*};
}

via_redb_error!(
    redb::DatabaseError,
    redb::StorageError,
    redb::TableError,
    redb::TransactionError,
    redb::CompactionError,
    redb::SetDurabilityError
);

impl From<redb::CommitError> for Error {
    fn from(error: redb::CommitError) -> Self {
        match error {
            redb::CommitError::TransactionPoisoned => {
                Error::new(code::POISONED, "the transaction was poisoned by an earlier failure and was rolled back")
            }
            other => Error::new(code::COMMIT_FAILED, other.to_string()),
        }
    }
}
