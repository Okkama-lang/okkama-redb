# Verification record

Checks of okkama-redb 0.1.0 against the Okkama Rust SDK 0.7.4 (`okkama-ext` 0.1.0, ABI 1) and the
released Okkama/Blade 0.7.3. The SDK is not published (Okkama-lang/okkama#1238): every run below
packs it from a public Okkama commit with the `package()` stage of that commit's
`tools/sdk/check.py` (`scripts/sdk-candidate.sh`) and reaches it through Cargo source replacement
(`[source.crates-io] replace-with` onto a directory source). `native/Cargo.toml` keeps
`okkama-ext = "0.1.0"`; `native/Cargo.lock` records the SDK crates as crates.io packages.

The scenario of every run:

- `scripts/okkama-tests.sh` as an independent consumer under `env -i` with an empty `HOME`,
  `CARGO_HOME` and `TMPDIR`, only the released Okkama and the Rust toolchain on `PATH`:
  - `blade new`, then a path dependency on a copy of this repository and `[native] allow`;
  - `blade sync`, then `blade build` (`cargo build --release --locked`; `native/Cargo.lock` is
    unchanged afterwards), then `blade run` of the README quickstart, whose output is compared with
    `examples/quickstart.expected`;
  - `blade run --no-native` refuses;
  - the four suites (`tests/transactions.ok`, `cursors.ok`, `lifecycle.ok`, `crash.ok`, 22 tests)
    with `okkama run -t --ext` on the library Blade built.
- The scenario runs twice: plain, and with `OKKAMA_EXT_CHECK=1`.
- `okkama ext declare` of the built library matches `src/native.ok`.

The package needs no service: redb is an embedded file database, and the tests use files in
temporary directories.

## CANDIDATE run: SDK 183536218, archives with LICENSE (2026-12-05)

This is a candidate run, not a release run. The SDK code is unchanged since 9b0bcf240; what
changed is that every `.crate` now also carries the project's LICENSE (#1238).

| Input | Value |
|---|---|
| SDK commit | `183536218c4974dbe638a881cd6d367ef29e029f` (Okkama `release/074`, public) |
| `okkama-ext-0.1.0.crate` | sha256 `be7ae499fa33d0f86a050ad5617bd84e6b1868ef93a1817e1c9d1b85d4a39211` |
| `okkama-ext-abi-0.1.0.crate` | sha256 `514da5d29c86586aa61706bfe736e4fcc135dc39fb5e3d5f6d82501f8a8e3554` |
| `okkama-ext-macros-0.1.0.crate` | sha256 `50951a7998385bfa24c90fdb6b473339191c8af81a6381095d5aa902a7404699` |
| Host | Okkama/Blade 0.7.3: `okkama-0.7.3-linux-x86_64.tar.gz` sha256 `e93a96fcbafbd64d27b8c395f6ef08b4f6982c7e247bde56ff6e24586627b612`, `okkama-0.7.3-macos-aarch64.tar.gz` sha256 `4a59e1f363728b38f4a67c8eec4f9d969309bd57c4129be559959a07e5649891` (checked against the release `.sha256` and the pin) |
| Rust | 1.97.1 (8bab26f4f 2026-07-14) |
| redb | 5.0.1 (crates.io, checksum from the lock) |
| Services | none |

The three sha256 values are the ones Okkama's coordinator expected from `check.py`. They came out
the same on macOS arm64 (local) and on both CI runners, and CI fails on any other bytes
(`OKKAMA_SDK_CRATE_SHA256`). `check.py` reported "LICENSE in every package, byte for byte as the
repository's". In the unpacked directory source of the local run, `okkama-ext-0.1.0/LICENSE`,
`okkama-ext-abi-0.1.0/LICENSE` and `okkama-ext-macros-0.1.0/LICENSE` are each identical (`cmp`) to
the repository's LICENSE at that commit (GPL-3.0, sha256 `3972dc97…6986`). The consumer's
`CARGO_HOME` holds no unpacked crates, because Cargo reads them from the directory source.

| Where | Result |
|---|---|
| CI [47501139050](https://github.com/Okkama-lang/okkama-redb/actions/runs/47501139050), commit ab9c9b7, Linux x86_64 (`ubuntu-24.04`, native runner, `uname -m` checked) | green: the library is an ELF 64-bit x86-64 `.so`; quickstart output as expected; `--no-native` refuses; 22/22 plain and 22/22 with `OKKAMA_EXT_CHECK=1`; exports match `src/native.ok`; lock unchanged |
| Same run, macOS arm64 (`macos-15`) | green: the library is a Mach-O arm64 `.dylib`; otherwise as on Linux |
| Same run, Rust core on both (fmt, clippy, locked build, unit, file and SIGKILL crash tests); Okkama checks with 0.7.3 | green |
| Local, macOS arm64 | 22/22 plain and 22/22 with `OKKAMA_EXT_CHECK=1`; quickstart as expected; `--no-native` refuses; exports match; lock unchanged |

## Earlier run: SDK 9b0bcf240 (2026-12-05)

SDK `9b0bcf240c627178a4bf8d73dddc51ddbcb3778c` (archives without LICENSE). `.crate` sha256:

- `okkama-ext` `9e49cb98…dd5e`
- `okkama-ext-abi` `a5fb8bc8…3695`
- `okkama-ext-macros` `e65445c9…2970`

Same host and Rust as above. CI [47496418920](https://github.com/Okkama-lang/okkama-redb/actions/runs/47496418920)
was green on Linux x86_64 and macOS arm64, and the same scenario passed locally on macOS arm64.

## Before the release

Repeat only what changes:

- A different SDK commit or different `.crate` bytes: set `OKKAMA_SDK_COMMIT` and
  `OKKAMA_SDK_CRATE_SHA256` in the workflow (or use the `sdk_candidate` / `sdk_crate_sha256`
  inputs of a manual run), push, and repeat the local scenario.
- A host other than the released 0.7.3: everything above that ran on 0.7.3.
