//! The three key and value types a table may have, and how each crosses the
//! extension boundary: every key and value travels as bytes.
//!
//! | Kind  | redb type | Okkama type | On the boundary                     |
//! |-------|-----------|-------------|-------------------------------------|
//! | bytes | `&[u8]`   | `@byte`     | the bytes                           |
//! | int   | `i64`     | `int`       | 8 bytes, big-endian two's complement |
//! | text  | `&str`    | `string`    | UTF-8                               |
//!
//! redb stores the type with the table, so a table created with one kind
//! cannot be opened with another (`type_mismatch`), and keys order as their
//! type does: bytes lexicographically, ints numerically (negative first), text
//! by UTF-8 bytes.

use crate::error::Error;
use redb::Key;

/// A key or value type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bytes,
    Int,
    Text,
}

impl Kind {
    /// The kind numbered as in `src/redb.ok`: 0 bytes, 1 int, 2 text.
    pub fn from_code(code: i64) -> Result<Kind, Error> {
        match code {
            0 => Ok(Kind::Bytes),
            1 => Ok(Kind::Int),
            2 => Ok(Kind::Text),
            _ => Err(Error::invalid(format!("unknown kind {code}"))),
        }
    }

    /// Checks that raw is a valid encoding of this kind.
    pub fn check(self, raw: &[u8]) -> Result<(), Error> {
        match self {
            Kind::Bytes => Ok(()),
            Kind::Int => <i64 as Datum>::decode(raw).map(|_| ()),
            Kind::Text => <&str as Datum>::decode(raw).map(|_| ()),
        }
    }
}

/// A redb key type that crosses the boundary as bytes.
pub trait Datum: Key + 'static {
    fn decode(raw: &[u8]) -> Result<Self::SelfType<'_>, Error>;
    fn encode(value: Self::SelfType<'_>) -> Vec<u8>;
}

impl Datum for &'static [u8] {
    fn decode(raw: &[u8]) -> Result<&[u8], Error> {
        Ok(raw)
    }

    fn encode(value: &[u8]) -> Vec<u8> {
        value.to_vec()
    }
}

impl Datum for &'static str {
    fn decode(raw: &[u8]) -> Result<&str, Error> {
        std::str::from_utf8(raw).map_err(|_| Error::invalid("text must be UTF-8"))
    }

    fn encode(value: &str) -> Vec<u8> {
        value.as_bytes().to_vec()
    }
}

impl Datum for i64 {
    fn decode(raw: &[u8]) -> Result<i64, Error> {
        let bytes: [u8; 8] = raw.try_into().map_err(|_| Error::invalid("an int travels as exactly 8 bytes"))?;
        Ok(i64::from_be_bytes(bytes))
    }

    fn encode(value: i64) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }
}

/// A table: its name and the kinds of its keys and values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    pub key: Kind,
    pub value: Kind,
}

impl Spec {
    pub fn new(name: impl Into<String>, key: Kind, value: Kind) -> Result<Spec, Error> {
        let name = name.into();
        if name.is_empty() {
            return Err(Error::invalid("a table name must not be empty"));
        }
        Ok(Spec { name, key, value })
    }
}

/// Work done on a table whose key and value types are known only at run
/// time: [`dispatch`] picks the redb types.
pub trait TableOp {
    type Output;
    fn run<K: Datum, V: Datum>(self, spec: &Spec) -> Result<Self::Output, Error>;
}

/// Runs op with the redb types of spec's kinds.
pub fn dispatch<O: TableOp>(spec: &Spec, op: O) -> Result<O::Output, Error> {
    use Kind::*;
    match (spec.key, spec.value) {
        (Bytes, Bytes) => op.run::<&'static [u8], &'static [u8]>(spec),
        (Bytes, Int) => op.run::<&'static [u8], i64>(spec),
        (Bytes, Text) => op.run::<&'static [u8], &'static str>(spec),
        (Int, Bytes) => op.run::<i64, &'static [u8]>(spec),
        (Int, Int) => op.run::<i64, i64>(spec),
        (Int, Text) => op.run::<i64, &'static str>(spec),
        (Text, Bytes) => op.run::<&'static str, &'static [u8]>(spec),
        (Text, Int) => op.run::<&'static str, i64>(spec),
        (Text, Text) => op.run::<&'static str, &'static str>(spec),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints_cross_as_eight_big_endian_bytes() {
        assert_eq!(<i64 as Datum>::encode(-2), vec![255, 255, 255, 255, 255, 255, 255, 254]);
        assert_eq!(<i64 as Datum>::decode(&[0, 0, 0, 0, 0, 0, 1, 2]).unwrap(), 258);
        assert_eq!(<i64 as Datum>::decode(&[1, 2]).unwrap_err().code(), "invalid_argument");
    }

    #[test]
    fn text_must_be_utf8() {
        assert_eq!(<&str as Datum>::decode("caf\u{e9}".as_bytes()).unwrap(), "caf\u{e9}");
        assert!(Kind::Text.check(&[0xff]).is_err());
        assert!(Kind::Bytes.check(&[0xff]).is_ok());
    }

    #[test]
    fn kinds_and_names_are_checked() {
        assert_eq!(Kind::from_code(1).unwrap(), Kind::Int);
        assert!(Kind::from_code(3).is_err());
        assert!(Spec::new("", Kind::Bytes, Kind::Bytes).is_err());
    }
}
