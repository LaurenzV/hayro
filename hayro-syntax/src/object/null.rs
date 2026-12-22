use core::fmt::{Display, Formatter};

/// The null object.
#[derive(Debug, Eq, PartialEq, Clone, Copy, Hash)]
pub struct Null;

impl Display for Null {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str("null")
    }
}

#[cfg(test)]
mod tests {
    use crate::object::{FromBytes, Null};

    #[test]
    fn display() {
        assert_eq!(format!("{}", Null), "null");
    }

    #[test]
    fn null() {
        assert_eq!(Null::from_bytes(b"null").unwrap(), Null);
    }

    #[test]
    fn null_trailing() {
        assert!(Null::from_bytes(b"nullabs").is_none());
    }
}
