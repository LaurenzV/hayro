use crate::reader::Reader;
use crate::trivia::is_regular_character;
use core::fmt::{Debug, Display, Formatter};

#[rustfmt::skip]
static POWERS_OF_10: [f64; 23] = [
    1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9,
    1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
    1e20, 1e21, 1e22,
];

const MAX_EXACT_MANTISSA: u64 = 1 << 53;

/// A number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Number(pub(crate) InternalNumber);

impl Number {
    /// The number zero.
    pub const ZERO: Self = Self::from_i32(0);
    /// The number one.
    pub const ONE: Self = Self::from_i32(1);

    /// Returns the number as a f64.
    pub fn as_f64(&self) -> f64 {
        match self.0 {
            InternalNumber::Real(r) => r,
            InternalNumber::Integer(i) => i as f64,
        }
    }

    /// Returns the number as a f32.
    pub fn as_f32(&self) -> f32 {
        match self.0 {
            InternalNumber::Real(r) => r as f32,
            InternalNumber::Integer(i) => i as f32,
        }
    }

    /// Returns the number as an i64.
    pub fn as_i64(&self) -> i64 {
        match self.0 {
            InternalNumber::Real(r) => r as i64,
            InternalNumber::Integer(i) => i,
        }
    }

    /// Create a new `Number` from an f32 number.
    pub const fn from_f32(num: f32) -> Self {
        Self(InternalNumber::Real(num as f64))
    }

    /// Create a new `Number` from an i32 number.
    pub const fn from_i32(num: i32) -> Self {
        Self(InternalNumber::Integer(num as i64))
    }
}

impl Number {
    #[inline]
    pub(crate) fn read(r: &mut Reader<'_>) -> Option<Self> {
        r.attempt(Self::read_simple)
            .or_else(|| r.attempt(read_inner))
    }

    #[inline(always)]
    pub(crate) fn read_simple(r: &mut Reader<'_>) -> Option<Self> {
        let negative = match r.peek_byte() {
            Some(b'-') => {
                r.forward();
                true
            }
            Some(b'+') => {
                r.forward();
                false
            }
            _ => false,
        };

        let mut mantissa: u64 = 0;
        let mut read_digits = |r: &mut Reader<'_>| {
            let start = r.offset();
            while let Some(d) = r
                .peek_byte()
                .map(|b| b.wrapping_sub(b'0'))
                .filter(|d| *d < 10)
            {
                mantissa = mantissa.wrapping_mul(10).wrapping_add(d as u64);
                r.forward();
            }
            r.offset() - start
        };

        let mut digits = read_digits(r);
        let mut decimal_shift = None;
        if r.peek_byte() == Some(b'.') {
            r.forward();
            let fraction_digits = read_digits(r);
            decimal_shift = Some(fraction_digits as u32);
            digits += fraction_digits;
        }

        if digits == 0 || digits > 18 || r.peek_byte().is_some_and(is_regular_character) {
            return None;
        }

        Self::from_parts(negative, mantissa, decimal_shift)
    }

    #[inline(always)]
    fn from_parts(negative: bool, mantissa: u64, decimal_shift: Option<u32>) -> Option<Self> {
        match decimal_shift {
            None => {
                let value = mantissa as i64;
                Some(Self(InternalNumber::Integer(if negative {
                    value.wrapping_neg()
                } else {
                    value
                })))
            }
            Some(shift) => {
                if mantissa > MAX_EXACT_MANTISSA {
                    return None;
                }

                let value = mantissa as f64 / POWERS_OF_10.get(shift as usize)?;
                Some(Self(InternalNumber::Real(if negative {
                    -value
                } else {
                    value
                })))
            }
        }
    }
}

impl Display for Number {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            InternalNumber::Real(value) => write!(f, "{value:?}"),
            InternalNumber::Integer(value) => write!(f, "{value}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum InternalNumber {
    Real(f64),
    Integer(i64),
}

pub(super) fn skip(r: &mut Reader<'_>) -> Option<()> {
    let has_sign = r.forward_if(|b| b == b'+' || b == b'-').is_some();

    // Some PDFs have weird trailing minuses, so try to accept those as well.
    match r.peek_byte()? {
        b'.' => {
            r.read_byte()?;
            // See PDFJS-9252 - treat a single . as 0.
            r.forward_while(is_digit_or_minus);
        }
        b'0'..=b'9' | b'-' => {
            r.forward_while_1(is_digit_or_minus)?;

            if let Some(()) = r.forward_tag(b".") {
                r.forward_while(is_digit_or_minus);
            }
        }
        // See PDFJS-bug1753983 and PDFJS-bug1953099 - accept just + or - as a zero.
        _ if has_sign => {}
        _ => return None,
    }

    // See issue 994. Don't accept numbers that are followed by a regular character.
    if r.peek_byte().is_some_and(is_regular_character) {
        return None;
    }

    Some(())
}

#[inline(always)]
fn read_inner(r: &mut Reader<'_>) -> Option<Number> {
    let start_offset = r.offset();
    let (has_sign, negative) = match r.peek_byte()? {
        b'-' => {
            r.forward();
            (true, true)
        }
        b'+' => {
            r.forward();
            (true, false)
        }
        _ => (false, false),
    };

    let mut mantissa: u64 = 0;
    let mut has_dot = false;
    let mut decimal_shift: u32 = 0;
    let mut has_digits = false;
    let mut overflowed = false;
    let mut number_end = None;

    loop {
        match r.peek_byte() {
            Some(b'0'..=b'9') => {
                let d = r.read_byte().unwrap();
                if !overflowed {
                    if let Some(value) = mantissa
                        .checked_mul(10)
                        .and_then(|v| v.checked_add((d - b'0') as u64))
                    {
                        mantissa = value;
                    } else {
                        overflowed = true;
                    }
                }
                has_digits = true;
                if has_dot {
                    decimal_shift += 1;
                }
            }
            Some(b'.') if !has_dot => {
                r.forward();
                has_dot = true;
            }
            // Some weird PDFs have trailing minus in the fraction of number.
            Some(b'-') if has_digits => {
                number_end = Some(r.offset());
                r.forward();
                r.forward_while(is_digit_or_minus);
                break;
            }
            _ => break,
        }
    }

    if !has_digits {
        if has_dot || (has_sign && r.peek_byte().is_some_and(|b| !is_regular_character(b))) {
            // Treat numbers like just `-`, `+` or `-.` as zero.
            return Some(Number(InternalNumber::Integer(0)));
        }
        return None;
    }

    // See issue 994. Don't accept numbers that are followed by a regular character.
    if r.peek_byte().is_some_and(is_regular_character) {
        return None;
    }

    let integer_overflow = !has_dot && mantissa > i64::MAX as u64;

    if !overflowed
        && !integer_overflow
        && let Some(number) =
            Number::from_parts(negative, mantissa, has_dot.then_some(decimal_shift))
    {
        return Some(number);
    }

    let end_offset = number_end.unwrap_or_else(|| r.offset());
    let number = core::str::from_utf8(r.range(start_offset..end_offset)?).ok()?;

    if !has_dot && let Ok(value) = number.parse::<i64>() {
        return Some(Number(InternalNumber::Integer(value)));
    }

    let value = number.parse::<f64>().ok()?;
    Some(Number(InternalNumber::Real(value)))
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

fn is_digit_or_minus(byte: u8) -> bool {
    is_digit(byte) || byte == b'-'
}

#[cfg(test)]
mod tests {
    use crate::object::{FromBytes, Number};
    use crate::reader::Reader;

    #[test]
    fn display() {
        assert_eq!(format!("{}", Number::from_i32(10)), "10");
        assert_eq!(format!("{}", Number::from_f32(10.0)), "10.0");
        assert_eq!(format!("{}", Number::from_f32(10.5)), "10.5");
    }

    #[test]
    fn int_1() {
        assert_eq!(i32::from_bytes(b"0").unwrap(), 0);
    }

    #[test]
    fn int_3() {
        assert_eq!(i32::from_bytes(b"+32").unwrap(), 32);
    }

    #[test]
    fn int_4() {
        assert_eq!(i32::from_bytes(b"-32").unwrap(), -32);
    }

    #[test]
    fn int_6() {
        assert_eq!(i32::from_bytes(b"98349").unwrap(), 98349);
    }

    #[test]
    fn int_7() {
        assert_eq!(i32::from_bytes(b"003245").unwrap(), 3245);
    }

    #[test]
    fn int_min_stays_integer() {
        let number = Number::from_bytes(b"-9223372036854775808").unwrap();
        assert_eq!(number.0, super::InternalNumber::Integer(i64::MIN));
        assert_eq!(number.as_i64(), i64::MIN);
    }

    #[test]
    fn real_1() {
        assert_eq!(f32::from_bytes(b"3").unwrap(), 3.0);
    }

    #[test]
    fn real_3() {
        assert_eq!(f32::from_bytes(b"+32").unwrap(), 32.0);
    }

    #[test]
    fn real_4() {
        assert_eq!(f32::from_bytes(b"-32").unwrap(), -32.0);
    }

    #[test]
    fn real_5() {
        assert_eq!(f32::from_bytes(b"-32.01").unwrap(), -32.01);
    }

    #[test]
    fn real_6() {
        assert_eq!(f32::from_bytes(b"-.345").unwrap(), -0.345);
    }

    #[test]
    fn real_7() {
        assert_eq!(f32::from_bytes(b"-.00143").unwrap(), -0.00143);
    }

    #[test]
    fn real_8() {
        assert_eq!(f32::from_bytes(b"-12.0013").unwrap(), -12.0013);
    }

    #[test]
    fn real_9() {
        assert_eq!(f32::from_bytes(b"98349.432534").unwrap(), 98_349.43);
    }

    #[test]
    fn real_10() {
        assert_eq!(f32::from_bytes(b"-34534656.34").unwrap(), -34534656.34);
    }

    #[test]
    fn lone_sign() {
        for input in ["+ ", "+(", "+<", "+]", "+/", "- ", "-(", "-<", "-]", "-/"] {
            assert_eq!(i32::from_bytes(input.as_bytes()), Some(0), "{input:?}");
        }

        for input in ["+", "-", "+abc", "-abc"] {
            assert_eq!(i32::from_bytes(input.as_bytes()), None, "{input:?}");
        }
    }

    #[test]
    fn real_failing() {
        assert!(f32::from_bytes(b"+abc").is_none());
    }

    #[test]
    fn number_1() {
        assert_eq!(Number::from_bytes(b"+32").unwrap().as_f64() as f32, 32.0);
    }

    #[test]
    fn number_2() {
        assert_eq!(
            Number::from_bytes(b"-32.01").unwrap().as_f64() as f32,
            -32.01
        );
    }

    #[test]
    fn number_3() {
        assert_eq!(
            Number::from_bytes(b"-.345").unwrap().as_f64() as f32,
            -0.345
        );
    }

    #[test]
    fn large_number() {
        assert_eq!(Number::from_bytes(b"38359922").unwrap().as_i64(), 38359922);
    }

    #[test]
    fn large_number_2() {
        assert_eq!(u32::from_bytes(b"4294966260").unwrap(), 4294966260);
    }

    #[test]
    fn twenty_digit_real_does_not_wrap() {
        let got = Number::from_bytes(b"190.50000762939453225")
            .unwrap()
            .as_f64();
        assert_eq!(got, 190.500_007_629_394_53);
    }

    #[test]
    fn nineteen_digit_real_stays_exact() {
        let got = Number::from_bytes(b"190.5000076293945313")
            .unwrap()
            .as_f64();
        assert_eq!(got, 190.500_007_629_394_53);
    }

    #[test]
    fn oversized_integer_uses_float_fallback() {
        let n = Number::from_bytes(b"9999999999999999999").unwrap();
        assert_eq!(n.as_f64(), 9_999_999_999_999_999_999_u64 as f64);
        assert_eq!(n.as_i64(), i64::MAX);
    }

    #[test]
    fn oversized_negative_integer_uses_float_fallback() {
        let n = Number::from_bytes(b"-1234567890123456789012345").unwrap();
        assert_eq!(n.as_f64(), -1.234_567_890_123_456_8e24);
        assert_eq!(n.as_i64(), i64::MIN);
    }

    #[test]
    fn integer_overflow_then_fraction_uses_float_fallback() {
        let got = Number::from_bytes(b"12345678901234567890123.456")
            .unwrap()
            .as_f64();
        assert_eq!(got, 1.234_567_890_123_456_8e22);
    }

    #[test]
    fn f32_max_uses_float_fallback() {
        let got = f32::from_bytes(b"340282346638528859811704183484516925440").unwrap();
        assert_eq!(got, f32::MAX);
    }

    #[test]
    fn float_fallback_ignores_trailing_minus() {
        let input = "1234567890123456789012345-123".as_bytes();
        let mut reader = Reader::new(input);
        let got = Number::read(&mut reader).unwrap().as_f64();
        assert_eq!(got, 1.234_567_890_123_456_8e24);
        assert_eq!(reader.offset(), input.len());
    }

    #[test]
    fn reals_are_correctly_rounded() {
        let tiny = format!("0.{}1", "0".repeat(309));

        for input in ["519188.22107137204", "-0.000123", &tiny] {
            let got = Number::from_bytes(input.as_bytes()).unwrap().as_f64();
            assert_eq!(got, input.parse::<f64>().unwrap());
        }
    }
}
