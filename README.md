# okkama-redb

[![CI](https://github.com/Okkama-lang/okkama-redb/actions/workflows/ci.yml/badge.svg?branch=work/redb-package)](https://github.com/Okkama-lang/okkama-redb/actions/workflows/ci.yml)

Embedded key-value database for [Okkama](https://github.com/Okkama-lang/okkama): a Blade package
(`redb`) with a native extension (C ABI 1, Rust SDK `okkama-ext`) over the
[`redb`](https://github.com/cberner/redb) crate. One file, no server: typed tables, snapshot read
transactions, one write transaction at a time with explicit commit and abort, bounded range cursors,
crash-safe commits.

Status: 0.1.0, work in progress on branch `work/redb-package`. Not released, not tagged, not
published to any registry.

License: MIT OR Apache-2.0, at your option; see [License](#license).

## Requirements and compatibility

| Component | Version | Notes |
|---|---|---|
| Okkama / Blade | 0.7.3 (released archives, sha256 checked) | `blade build/run` with `[native]`, `okkama run --ext` |
| Okkama Rust SDK | `okkama-ext` 0.1.0, ABI 1, MIT OR Apache-2.0 (SDK 0.7.4: Okkama `cef6eed4c` on `release/074`, not public yet; earlier runs on 183536218) | **not published yet**, see [Install](#install) |
| Rust | 1.97 or later (edition 2024) | builds the extension through Blade |
| `redb` crate | 5.0.1 (pinned, MIT or Apache-2.0) | file format of redb 5.x; files of redb 4 or older are `upgrade_required` |

| Platform | Okkama side (check, module tests, Blade sync) | Rust core (unit, file and crash tests) | Extension, `blade build/run`, Okkama suites |
|---|---|---|---|
| macOS arm64 | CI, verified locally | CI, verified locally | CI (SDK 0.7.4 candidate), verified locally |
| Linux x86_64 | CI | CI | CI on a native x86_64 runner (SDK 0.7.4 candidate) |

## Install

A project depends on the package by path or git like any Blade package and opts into its native
code:

```toml
[dependencies]
redb = { path = "../okkama-redb", version = "0.1.0" }

[native]
allow = ["redb"]
```

`blade sync` installs it into `pkg/redb`; `blade build` compiles the extension with
`cargo build --release --locked` (a Rust toolchain is required) and `blade run` loads it.

**Until the SDK is published.** `native/Cargo.toml` asks for `okkama-ext = "0.1.0"` from crates.io,
and `native/Cargo.lock` records the three SDK crates as crates.io packages, so nothing changes here
once the SDK is published. Until then, pack the SDK from an Okkama checkout and let Cargo take
crates.io from a local directory:

```sh
# OKKAMA = a checkout of Okkama at the SDK commit (release/074 for SDK 0.7.4)
scripts/sdk-candidate.sh "$OKKAMA" /tmp/okkama-sdk
mkdir -p .cargo && cp /tmp/okkama-sdk/config.toml .cargo/config.toml   # in your project
```

`scripts/sdk-candidate.sh` runs the packaging stage of Okkama's own `tools/sdk/check.py` (`git
archive` of `okkama-rs`, `cargo package` of `okkama-ext`, `okkama-ext-abi` and
`okkama-ext-macros`), so the `.crate` files are byte for byte the ones a release publishes; extra
`NAME-VERSION.crate=SHA256` arguments make it fail on any other bytes. It then fills a Cargo
directory source with those three crates and every crates.io package of `native/Cargo.lock`
(downloaded and checked against the lock's checksums). The generated `config.toml` replaces
crates.io with that directory; `blade build` then runs `cargo build --release --locked` unchanged.

## Quickstart

This is `examples/quickstart.ok`, run by `scripts/okkama-tests.sh` through `blade run` in a clean
project and compared with `examples/quickstart.expected`; `scripts/check.sh` keeps this README
identical to both.

<!-- quickstart:begin -->
```okkama
module quickstart;

import "pkg/redb/src/redb" take Redb, Table, Bound, Text, Int64, Bytes, RedbError;
import "fs/temp" take TemporaryDirectory;
import "encoding/utf" take Utf8Encoded, Utf8Decoded;
import "async/atomic" take Atomic;
import "io/stdout" take Stdout;

// Writes a few typed entries, reopens the file, reads them back and walks a
// key range. The file lives in a temporary directory.

async main() is int {
    let out = Stdout();
    let scratch = TemporaryDirectory(prefix: "quickstart-");
    let path = scratch.path().child("app.redb").string();
    let users = Table(name: "users", keys: Text(), values: Bytes());
    let scores = Table(name: "scores", keys: Int64(), values: Text());

    // One write transaction: nothing is visible until commit().
    let db = await Redb(path: path).open();
    let txn = await db.write();
    await users.put(txn, "ada", Utf8Encoded("Ada Lovelace").bytes());
    await users.put(txn, "empty", []);
    let names is %int:string = [3: "three", 1: "one", 4: "four", -1: "minus one", 5: "five"];
    for names.keys() -> score {
        await scores.put(txn, score, names[score]);
    }
    await txn.commit();
    await db.close();

    // Reopened, everything committed is there; an empty value is not a miss.
    let again = await Redb(path: path).open();
    let read = await again.read();
    match await users.get(read, "ada") {
        case Maybe.some(value): out.writeln("ada: ", Utf8Decoded(value).string());
        case Maybe.none: out.writeln("ada: missing");
    }
    out.writeln("empty: ", (await users.get(read, "empty")) == Maybe.some(@byte()));
    out.writeln("nobody: ", (await users.get(read, "nobody")) == Maybe<@byte>.none);
    out.writeln("scores: ", (await scores.count(read)).string());

    // A key range in key order, read in batches; leaving early is fine.
    let seen = Atomic("");
    for await scores.range(txn: read, start: Bound.included(0), end: Bound.excluded(5)) -> entry {
        seen.replace(seen.value() + " " + entry.key().string() + "=" + entry.value());
    }
    out.writeln("range [0, 5):", seen.value());

    // A write transaction that is not committed leaves nothing behind.
    let dropped = await again.write();
    await scores.put(dropped, 99, "never");
    await dropped.abort();
    out.writeln("after abort: ", (await scores.get(await again.read(), 99)) == Maybe<string>.none);

    // Typed errors: a table keeps the types it was created with.
    let wrong = Table(name: "scores", keys: Text(), values: Text());
    let refused = try {
        await wrong.get(read, "1");
        "read";
    }
    catch RedbError.type_mismatch(_message) {
        "RedbError.type_mismatch";
    };
    out.writeln("wrong types: ", refused);
    await again.close();
    0;
}
```
<!-- quickstart:end -->

Output:

<!-- output:begin -->
```text
ada: Ada Lovelace
empty: true
nobody: true
scores: 5
range [0, 5): 1=one 3=three 4=four
after abort: true
wrong types: RedbError.type_mismatch
```
<!-- output:end -->

Every argument is either positional or named in one call (Okkama does not mix them): write
`scores.range(txn: read, start: ..., end: ...)`, or `scores.get(read, key)`.

## API

Module `redb` (`import "pkg/redb/src/redb" take ...`). `okkama man` reads the doc comments of
[`src/redb.ok`](src/redb.ok).

### Types

| Type | What it is |
|---|---|
| `Redb(path, read_only = false, create = true, cache_bytes = 0, check_integrity = false, lock_timeout = 5 s)` | a file and how to open it; `await open()` gives a `Database` |
| `Database` | an open file: `read()`, `write(durability)`, `close()`, `closed()`, `compact(maximum)`, `check_integrity()`, `transactions()`, `cursors()` |
| `ReadTransaction` | a snapshot: `tables()`, `close()` |
| `WriteTransaction` | the one writer: `commit()`, `abort()`, `outcome()`, `tables()` |
| `Table<K, V>(name, keys, values)` | a typed table: `get`, `put`, `delete`, `count`, `delete_table`, `entries`, `range` |
| `Bytes()`, `Int64()`, `Text()` | key and value codecs: `@byte`, `int` (signed 64-bit), `string` (UTF-8) |
| `Cursor<K, V>` / `Entry<K, V>` | a range read in batches (`for await`, `next()`, `close()`); `key()`, `value()` |
| `Bound<K>` | `unbounded`, `included(key)`, `excluded(key)` |
| `Durability` | `immediate` (default), `two_phase`, `none` |
| `Outcome` | `open`, `committed`, `aborted`, `rolled_back`, `unknown` |
| `RedbError` | the errors, below |

### Table actions

| Action | Transaction | Answer |
|---|---|---|
| `get(txn, key)` | read or write | `Maybe<V>`; an empty value is `some`, not `none` |
| `put(txn, key, value)` | write | `true` when it replaced a value |
| `delete(txn, key)` | write | `true` when the key was there |
| `count(txn)` | read or write | entries |
| `delete_table(txn)` | write | `true` when the table existed |
| `entries(txn, reverse = false, batch = 64, batch_bytes = 1 MiB)` | read or write | `Cursor<K, V>` over all entries |
| `range(txn, start, end, reverse = false, batch = 64, batch_bytes = 1 MiB)` | read or write | `Cursor<K, V>` between two `Bound`s |

A write transaction creates a table the first time it touches it. A read transaction sees a table
that was never created as empty (and does not create it).

### Errors

`RedbError`; no case carries a key or a value.

| Case | When |
|---|---|
| `invalid_argument(message)` | empty path or table name, bad batch, an `Int64` outside 64 bits; nothing ran |
| `not_found(message)` | the file is missing and the open may not create it (`create: false`, `read_only: true`) |
| `already_open(message)` | another handle, in this process or another, holds the file (see [Locking](#locking)) |
| `closed` | the database was closed |
| `ended` | the transaction was committed, aborted or closed, or the cursor closed |
| `read_only(message)` | `write()` on a database opened read-only |
| `type_mismatch(message)` | the table exists with other key or value types |
| `in_use(message)` | `compact()`/`check_integrity()` while a transaction or cursor is alive |
| `value_too_large(message)` | a key or value over redb's limit (about 3 GiB) |
| `corrupted(message)` / `upgrade_required(message)` | a damaged file / another redb file format |
| `io(message)` | an input/output error; the database may refuse writes until reopened |
| `poisoned` | `commit()` found the transaction poisoned by an earlier failure: rolled back |
| `commit_failed(message)` | `commit()` failed part way: in the file entirely or not at all |
| `cancelled` | the open was cancelled while repairing after a crash; the file was left as it was |
| `busy(waited)` | `write()` waited `lock_timeout` (waited in ms) for the writer slot |
| `indeterminate` | `commit()` after a table operation of the transaction was cancelled or is still running |
| `failed(code, message)` | a native failure this version does not know |

## Semantics

### Transactions and isolation

redb is MVCC with one writer. `read()` takes a snapshot of the last commit: a reader never sees
later commits, nor the writer's uncommitted writes (tested). Any number of readers run alongside
the writer. `write()` takes the single writer slot; a second `write()` waits for it, **without
holding a thread**: the extension's `try_begin_write` never blocks, and the wrapper retries with a
backoff from 1 to 50 ms until `lock_timeout` (5 s by default), then fails `busy` (tested). The
writer sees its own writes, also through a cursor.

A write transaction ends with `commit()` or `abort()`. A `WriteTransaction` that goes out of scope
without either, including when its scope ends with an error, is released and aborted: nothing it
wrote remains and the slot is free (tested). Operations on an ended transaction fail `ended`.

### Durability and crash consistency

- `Durability.immediate` (default): durable when `commit()` returns (one fsync).
- `Durability.two_phase`: also durable when `commit()` returns; the commit slot is synced before it
  becomes current (two fsyncs), which also holds on disks that reorder writes across a crash.
- `Durability.none`: visible to later transactions at once, durable only once a later `immediate`
  or `two_phase` commit returns. A crash loses it whole, never in part.

Crash consistency is tested by killing the writing process with SIGKILL in the middle of a stream of
commits and reopening the file: every commit the child reported as returned is there whole, no
transaction is there in part, the entry count matches, and `check_integrity()` passes. The Rust core
does this with durable commits and with mostly non-durable ones (`core/tests/crash.rs`), and
`tests/crash.ok` does it from Okkama with a second `okkama` process. The open after a crash
repairs the file (it reads the whole file); cancelling that open abandons the repair and leaves the
file as it was, so the next open repairs it (tested in the core).

### Cursors and memory

`entries()` and `range()` read lazily, in batches of at most `batch` entries and about `batch_bytes`
of keys and values (a batch always holds at least one entry): at most one batch is in memory,
whatever the table's size. Keys order as their type does: `Bytes` and `Text` by their (UTF-8)
bytes, `Int64` numerically, negatives first. A range whose start lies after its end is empty.

A cursor keeps no position in the extension: each batch asks for the entries after the last key the
wrapper **received**. A batch that never reached the program, because `next()` was cancelled, is
read again rather than skipped (tested), which is how the package stays clear of Okkama #1290
(results discarded after a cancellation). Leaving a `for await` early, `close()`, or the end of the
cursor's scope releases it; a cursor keeps its transaction's snapshot alive until then, even when
the transaction object itself is gone. 200 early-stopped cursors leave no transaction or cursor
behind, and `compact()` (which refuses while any snapshot is alive) then succeeds (tested).

### Cancellation and deadlines

Every action can be cancelled or bounded with `Within`/`Before`. Cancelling `write()` while it waits
takes nothing. A table operation already running finishes in the extension, but its answer is
discarded; the transaction then holds an unknown change, so the wrapper counts operations in flight
and `commit()` refuses with `indeterminate` until the transaction is aborted (tested with an 8 MiB
`put` under a 1 ms limit). `commit()` is never interrupted: once it started it runs to its end, and
`outcome()` tells how it ended, also after the caller was cancelled, so **a committed transaction is
never reported as lost** (tested with a 24 MiB commit under a 1 ms limit: the await timed out,
`outcome()` was `committed`, the data was there after reopening). A cancelled `open()` abandons a
crash repair. `next()` ends its batch early when cancelled. `compact()` and `check_integrity()` are
not interruptible.

### Locking

redb locks the file. One handle per file for writing: a second `open()`, in this process or
another, fails `already_open`; while a writer has it open, read-only opens fail too. Several
`read_only: true` handles (processes) share the file when no writer has it (tested). A
`WriteTransaction` still alive keeps the file locked even after `close()`.

### Lifetime and close

`Database.close()` closes the file; later `read()`/`write()` fail `closed`, and read transactions
still alive may fail `closed` at their next read (redb may still answer from pages already loaded).
If a write transaction is alive, `close()` answers `false` and the file stays open until that
transaction ends; the transaction can still commit (tested). Closing twice is allowed. A
`Database` released without `close()` (end of scope) closes its file in its destructor (tested by
reopening). `transactions()` and `cursors()` count the handles not yet released.

## Support boundaries

| Feature | Status |
|---|---|
| Typed tables: `Bytes`, `Int64`, `Text` keys and values | supported, tested |
| Read and write transactions, commit, abort, durability modes | supported, tested |
| Range and full cursors, reverse, batches | supported, tested |
| Read-only opens shared between processes | supported, tested |
| Compaction, integrity check | supported, tested |
| Multimap tables, savepoints, `SingleWriter`/`MultiWriter` multi-process modes | not provided |
| Floats, tuples, user types as keys or values | not provided: encode them into `Bytes` |
| Several processes writing one file | not supported (redb `ExclusiveWriter` mode) |
| Bolt/LMDB file compatibility | none: the file is redb's own format |

## Design: why redb through the SDK

The package wraps the `redb` crate directly in a native extension rather than reimplementing a
storage engine in Okkama or reading a foreign format (Bolt, LMDB). redb is pure Rust (no C
toolchain), ACID with copy-on-write B-trees, crash-safe by default, and its MVCC model (one writer,
snapshot readers) maps onto Okkama tasks without a server. The Rust side is two crates:
`core/` (no SDK code; all redb logic and error classification, tested on its own) and `native/`
(argument translation only). Every key and value crosses the ABI as `@byte` (an int as 8 bytes
big-endian), and the table's kinds pick the redb types, so one set of nine monomorphic paths
serves every typed table; Okkama generics (`Table<K, V>` with a `Codec<T>` role) give the program
its types.

## Layout

```
blade.toml            the Blade package (redb, native crate "native")
src/redb.ok           the module: Redb, Database, transactions, Table, Cursor, codecs, RedbError
src/native.ok         the extension's declarations (redb/native)
native/               the cdylib: SDK glue over core
core/                 redb logic, no SDK; tests/db.rs (files), tests/crash.rs (SIGKILL)
tests/*.ok            Okkama suites through the extension; tests/support/writer.ok is crash.ok's child
examples/quickstart.* the README quickstart and its output
docs/verification.md  what ran where, on which SDK candidate, with which results
scripts/              check.sh, okkama-tests.sh, install-okkama.sh,
                      sdk-candidate.sh + sdk-directory.py (the SDK as a Cargo directory source)
```

## Tests

```sh
# Okkama, without native code: fmt, check, lint, module tests, README identity,
# blade sync and compile in a clean project
scripts/check.sh

# Rust core: unit tests, file tests, crash tests (each kills a child process)
cargo test --locked --manifest-path core/Cargo.toml

# End to end: `blade new`, this repository copied as pkg/redb; blade sync,
# blade build (--locked), blade run (quickstart, output compared), --no-native
# refuses, then every tests/*.ok suite through the extension. okkama and blade
# 0.7.3 on PATH; the SDK packed as in Install.
scripts/sdk-candidate.sh "$OKKAMA" /tmp/okkama-sdk
OKKAMA_SDK_CANDIDATE=/tmp/okkama-sdk scripts/okkama-tests.sh
OKKAMA_SDK_CANDIDATE=/tmp/okkama-sdk OKKAMA_EXT_CHECK=1 scripts/okkama-tests.sh   # checked ABI views
```

CI runs the end-to-end script as an independent consumer: `env -i` with an empty `HOME`,
`CARGO_HOME` and `TMPDIR`, only the released Okkama and the Rust toolchain on `PATH`.

## CI

[`.github/workflows/ci.yml`](.github/workflows/ci.yml), on pushes and pull requests, read-only
token, no secrets ([runs](https://github.com/Okkama-lang/okkama-redb/actions/workflows/ci.yml)):

- **okkama** (Ubuntu 24.04, x86_64): installs released Okkama 0.7.3 (checksum verified) and runs
  `scripts/check.sh`.
- **core** (Ubuntu 24.04, x86_64, and macOS arm64): `rustfmt --check` (core and native glue),
  clippy `-D warnings`, `--locked` build, unit, file and crash tests.
- **sdk**: picks where the Rust SDK comes from: the Okkama commit `OKKAMA_SDK_COMMIT` with the
  sha256 of its three crates `OKKAMA_SDK_CRATE_SHA256` in the workflow (`cef6eed4c`, the SDK under
  MIT OR Apache-2.0 on `release/074`; not public yet, so the extension job cannot fetch it until it
  is), or both inputs `sdk_candidate` and `sdk_crate_sha256` of a manual run; crates.io once
  `okkama-ext` 0.1.0 is published there. A commit without the sha256 of all three crates, or sha256
  without a commit, fails.
- **extension** (native Linux x86_64 and macOS arm64 runners, `uname -m` checked): sparse checkout
  of that Okkama commit, `scripts/sdk-candidate.sh` with the expected `.crate` sha256
  (`OKKAMA_SDK_CRATE_SHA256`, what `tools/sdk/check.py` prints; any other bytes fail the job), then
  `scripts/okkama-tests.sh` as a clean consumer under `env -i` (empty `HOME` and `CARGO_HOME`),
  once plain and once with `OKKAMA_EXT_CHECK=1`; then `okkama ext declare` of the built library
  must match `src/native.ok` and the build must leave `native/Cargo.lock` unchanged. With no
  candidate and no published SDK the job fails with `BLOCKED` (never green).

## Findings

Found while building this package (released Okkama 0.7.2, SDK `fix/1257-blocking-cancel`):

- [#1294](https://github.com/Okkama-lang/okkama/issues/1294) (compiler): a default argument typed by
  an object's type parameter (`start is Bound<K> = Bound<K>.unbounded`, `Maybe<T>.none`) is an
  internal compiler error. Hence `entries()` beside `range()` instead of defaulted bounds.
- [#1295](https://github.com/Okkama-lang/okkama/issues/1295) (std): `Within`/`Before` cannot bound
  an action returning `void`, such as `commit()`; the tests wrap it in an action that returns a
  value.
- [#1290](https://github.com/Okkama-lang/okkama/issues/1290) (SDK, known): results discarded after a
  cancellation. Designed around, not hit: cursors resume after the last key the wrapper received,
  an unreturned transaction is dropped (aborted), and a commit's outcome stays readable.
- [#1238](https://github.com/Okkama-lang/okkama/issues/1238) (SDK, known): unpublished; CI and
  local runs build against the SDK packed from a public Okkama commit (see Install).

SDK 0.7.4 (Okkama `release/074`, 9b0bcf240 and 183536218) needed no change to the extension: it uses only
`extension!`, `#[native]`, `#[state(shared)]`, `Shared<T>`, `Failure` and `Cancel` from the crate
root. `Taken<T>` (#1290) is not needed: no native function takes a value out of a source (a cursor
keeps no position, see [Cursors and memory](#cursors-and-memory)).

## Platforms

- **macOS arm64**: verified locally end to end with the released 0.7.3 archive (sha256 checked) and
  the SDK 0.7.4 candidate packed by `tools/sdk/check.py`: `scripts/check.sh`;
  `scripts/okkama-tests.sh` under `env -i` with an empty `HOME` and `CARGO_HOME` (`blade new`,
  `blade sync`, `blade build`, `blade run` of the quickstart with identical output, `--no-native`
  refuses, all four Okkama suites, the crash suite killing a second `okkama` process), plain and
  with `OKKAMA_EXT_CHECK=1`. Also in CI (`extension` job).
- **Linux x86_64**: the same end to end in CI on a native x86_64 runner (Ubuntu 24.04), plus the
  Okkama checks and the Rust core (crash tests included).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this package by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

The native library is built from `native/` and `core/` together with the Rust crates pinned in
`native/Cargo.lock` and the Okkama Rust SDK. Those keep their own licenses, and whoever
distributes a built library has to follow them too. The SDK crates (`okkama-ext`,
`okkama-ext-abi`, `okkama-ext-macros`) are MIT OR Apache-2.0 from the SDK revision this package
pins (Okkama `cef6eed4c`, #1238) on; SDK revisions before it, such as 183536218, were
GPL-3.0-only.
