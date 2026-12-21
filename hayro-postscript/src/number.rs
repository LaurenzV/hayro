use crate::error::{Error, Result};
use crate::reader::Reader;
use core::num::IntErrorKind;

/// A PostScript number object (integer or real).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Number {
    Integer(i64),
    Real(f64),
}

impl Number {
    /// Return the value as an `f64`.
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Integer(v) => v as f64,
            Self::Real(v) => v,
        }
    }
}

pub(crate) fn parse(token: &[u8]) -> Result<Option<Number>> {
    let Ok(s) = core::str::from_utf8(token) else {
        return Ok(None);
    };

    if let Some((base, digits)) = s.split_once('#')
        && !base.is_empty()
        && base.bytes().all(|b| b.is_ascii_digit())
    {
        return radix(base, digits);
    }

    if !is_decimal(token) {
        return Ok(None);
    }

    if s.contains(['.', 'e', 'E']) {
        return real(s);
    }

    match s.parse::<i64>() {
        Ok(value) => Ok(Some(Number::Integer(value))),
        Err(e)
            if matches!(
                e.kind(),
                IntErrorKind::PosOverflow | IntErrorKind::NegOverflow
            ) =>
        {
            real(s)
        }
        Err(_) => Ok(None),
    }
}

fn radix(base: &str, digits: &str) -> Result<Option<Number>> {
    let Ok(base) = base.parse::<u32>() else {
        return Ok(None);
    };

    if !(2..=36).contains(&base) || digits.is_empty() || !digits.chars().all(|c| c.is_digit(base)) {
        return Ok(None);
    }

    match u64::from_str_radix(digits, base) {
        Ok(value) => Ok(Some(Number::Integer(value as i64))),
        Err(e) if *e.kind() == IntErrorKind::PosOverflow => Err(Error::LimitCheck),
        Err(_) => Ok(None),
    }
}

fn is_decimal(token: &[u8]) -> bool {
    let r = &mut Reader::new(token);

    if matches!(r.peek_byte(), Some(b'+' | b'-')) {
        r.forward();
    }

    let digit_start = r.offset();
    r.forward_while(|b| b.is_ascii_digit());
    let has_digits = r.offset() > digit_start;

    let has_dot = r.forward_tag(b".").is_some();

    if has_dot {
        r.forward_while(|b| b.is_ascii_digit());
    }

    if !has_digits && !has_dot {
        return false;
    }

    if matches!(r.peek_byte(), Some(b'e' | b'E')) {
        r.forward();

        if matches!(r.peek_byte(), Some(b'+' | b'-')) {
            r.forward();
        }

        r.forward_while(|b| b.is_ascii_digit());
    }

    r.peek_byte().is_none()
}

fn real(s: &str) -> Result<Option<Number>> {
    let Ok(value) = s.parse::<f64>() else {
        return Ok(None);
    };

    if value.is_finite() {
        Ok(Some(Number::Real(value)))
    } else {
        Err(Error::LimitCheck)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_num(input: &[u8]) -> Result<Option<Number>> {
        parse(input.trim_ascii_end())
    }

    #[test]
    fn signed_integers() {
        assert_eq!(read_num(b"123 "), Ok(Some(Number::Integer(123))));
        assert_eq!(read_num(b"-98 "), Ok(Some(Number::Integer(-98))));
        assert_eq!(read_num(b"43445 "), Ok(Some(Number::Integer(43445))));
        assert_eq!(read_num(b"0 "), Ok(Some(Number::Integer(0))));
        assert_eq!(read_num(b"+17 "), Ok(Some(Number::Integer(17))));
    }

    #[test]
    fn real_numbers() {
        assert_eq!(read_num(b"-.002 "), Ok(Some(Number::Real(-0.002))));
        assert_eq!(read_num(b"34.5 "), Ok(Some(Number::Real(34.5))));
        assert_eq!(read_num(b"-3.62 "), Ok(Some(Number::Real(-3.62))));
        assert_eq!(read_num(b"123.6e10 "), Ok(Some(Number::Real(123.6e10))));
        assert_eq!(read_num(b"1.0E-5 "), Ok(Some(Number::Real(1.0E-5))));
        assert_eq!(read_num(b"1E6 "), Ok(Some(Number::Real(1E6))));
        assert_eq!(read_num(b"-1. "), Ok(Some(Number::Real(-1.0))));
        assert_eq!(read_num(b"0.0 "), Ok(Some(Number::Real(0.0))));
        assert_eq!(read_num(b"1.e5 "), Ok(Some(Number::Real(1e5))));
    }

    #[test]
    fn radix_numbers() {
        assert_eq!(read_num(b"8#1777 "), Ok(Some(Number::Integer(0o1777))));
        assert_eq!(read_num(b"16#FFFE "), Ok(Some(Number::Integer(0xFFFE))));
        assert_eq!(read_num(b"2#1000 "), Ok(Some(Number::Integer(0b1000))));
        assert_eq!(read_num(b"36#ZZ "), Ok(Some(Number::Integer(1295))));
    }

    #[test]
    fn large_integers() {
        assert_eq!(
            read_num(b"4000000001 "),
            Ok(Some(Number::Integer(4000000001)))
        );
        assert_eq!(
            read_num(b"9223372036854775807 "),
            Ok(Some(Number::Integer(i64::MAX)))
        );
        assert_eq!(
            read_num(b"-9223372036854775808 "),
            Ok(Some(Number::Integer(i64::MIN)))
        );
    }

    #[test]
    fn integer_overflow_becomes_real() {
        assert_eq!(
            read_num(b"9223372036854775808 "),
            Ok(Some(Number::Real(9223372036854775808.0)))
        );
        assert_eq!(
            read_num(b"-9223372036854775809 "),
            Ok(Some(Number::Real(-9223372036854775809.0)))
        );
        assert_eq!(
            read_num(b"99999999999999999999999 "),
            Ok(Some(Number::Real(1e23)))
        );
    }

    #[test]
    fn real_overflow() {
        assert_eq!(read_num(b"1e400 "), Err(Error::LimitCheck));
        assert_eq!(read_num(b"-1e400 "), Err(Error::LimitCheck));
        assert_eq!(
            read_num(b"9".repeat(400).as_slice()),
            Err(Error::LimitCheck)
        );
    }

    #[test]
    fn radix_twos_complement() {
        assert_eq!(
            read_num(b"16#FFFFFFFF "),
            Ok(Some(Number::Integer(0xFFFFFFFF)))
        );
        assert_eq!(
            read_num(b"16#FFFFFFFFFFFFFFFF "),
            Ok(Some(Number::Integer(-1)))
        );
        assert_eq!(
            read_num(b"16#8000000000000000 "),
            Ok(Some(Number::Integer(i64::MIN)))
        );
    }

    #[test]
    fn radix_overflow() {
        assert_eq!(read_num(b"16#10000000000000000 "), Err(Error::LimitCheck));
        assert_eq!(read_num(b"8#9 "), Ok(None));
        assert_eq!(read_num(b"16#FFFFFFFFFFFFFFFFFFZ "), Ok(None));
    }

    #[test]
    fn invalid() {
        assert_eq!(read_num(b"abc"), Ok(None));
        assert_eq!(read_num(b"+abc"), Ok(None));
        assert_eq!(read_num(b"1a"), Ok(None));
        assert_eq!(read_num(b"- "), Ok(None));
        assert_eq!(read_num(b". "), Ok(None));
        assert_eq!(read_num(b"1e "), Ok(None));
        assert_eq!(read_num(b"-16#FF "), Ok(None));
    }
}
