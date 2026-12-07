use std::fmt;
use std::str::FromStr;

/// Identificador de objeto Git (SHA-1 de 20 bytes o SHA-256 de 32).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Oid {
    bytes: [u8; 32],
    len: u8,
}

/// El texto no es un identificador hexadecimal válido.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("identificador de objeto no válido: {0:?}")]
pub struct ParseOidError(pub String);

impl Oid {
    /// Oid nulo (SHA-1 de ceros); marca «sin commit», como en los diffs del WIP.
    pub const ZERO: Oid = Oid {
        bytes: [0; 32],
        len: 20,
    };

    /// Si es el oid nulo. En una comparación, el lado nulo es el árbol de
    /// trabajo (la misma convención que `git diff --raw`).
    pub fn is_zero(&self) -> bool {
        self.bytes.iter().all(|b| *b == 0)
    }

    /// Crea un `Oid` desde 20 o 32 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 20 && bytes.len() != 32 {
            return None;
        }
        let mut buf = [0; 32];
        buf[..bytes.len()].copy_from_slice(bytes);
        Some(Self {
            bytes: buf,
            len: u8::try_from(bytes.len()).ok()?,
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    /// Hex completo.
    pub fn to_hex(&self) -> String {
        self.to_string()
    }

    /// Los primeros `n` caracteres hex (7 por defecto en la UI).
    pub fn short(&self, n: usize) -> String {
        let mut hex = self.to_string();
        hex.truncate(n);
        hex
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.as_bytes() {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({})", self.short(10))
    }
}

impl FromStr for Oid {
    type Err = ParseOidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseOidError(s.to_owned());
        if (s.len() != 40 && s.len() != 64) || !s.is_ascii() {
            return Err(err());
        }
        let mut bytes = Vec::with_capacity(s.len() / 2);
        for pair in s.as_bytes().chunks(2) {
            let hi = hex_value(pair[0]).ok_or_else(err)?;
            let lo = hex_value(pair[1]).ok_or_else(err)?;
            bytes.push(hi << 4 | lo);
        }
        Self::from_bytes(&bytes).ok_or_else(err)
    }
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_hex() {
        let hex = "0123456789abcdef0123456789abcdef01234567";
        let oid: Oid = hex.parse().unwrap();
        assert_eq!(oid.to_string(), hex);
        assert_eq!(oid.short(7), "0123456");
        assert_eq!(oid.as_bytes().len(), 20);
    }

    #[test]
    fn supports_sha256() {
        let hex = "ab".repeat(32);
        let oid: Oid = hex.parse().unwrap();
        assert_eq!(oid.to_string(), hex);
    }

    #[test]
    fn rejects_bad_input() {
        assert!("xyz".parse::<Oid>().is_err());
        assert!("g".repeat(40).parse::<Oid>().is_err());
        assert!(Oid::from_bytes(&[0; 5]).is_none());
    }
}
