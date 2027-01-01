use crate::crypto::DecryptionTarget;
use crate::filter::ascii_hex;
use crate::object::{Origin, fmt_bytes};
use crate::reader::Reader;
use crate::trivia::is_white_space_character;
use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::fmt::{self, Debug, Display, Formatter};
use core::ops::Deref;

/// A PDF string object.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct String<'a>(Cow<'a, [u8]>);

impl<'a> String<'a> {
    /// Create a new string from its bytes.
    #[inline]
    pub fn new(bytes: impl Into<Cow<'a, [u8]>>) -> Self {
        Self(bytes.into())
    }

    /// Return the bytes of the string.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Return an owned copy of the string.
    pub fn to_owned(&self) -> OwnedString {
        OwnedString::new(self.as_bytes())
    }

    pub(crate) fn read(r: &mut Reader<'a>, origin: Origin<'a>) -> Option<Self> {
        let decoded = match r.peek_byte()? {
            b'<' => Cow::Owned(read_hex(r)?),
            b'(' => read_literal(r)?,
            _ => return None,
        };

        let decrypted = if origin.is_encrypted() {
            origin.decrypt(&decoded, DecryptionTarget::String)
        } else {
            None
        };

        match decrypted {
            Some(Cow::Owned(decrypted)) => Some(Self(Cow::Owned(decrypted))),
            _ => Some(Self(decoded)),
        }
    }
}

impl Deref for String<'_> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_bytes()
    }
}

impl AsRef<[u8]> for String<'_> {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl Debug for String<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        fmt_bytes(self.as_bytes(), f)
    }
}

impl Display for String<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match core::str::from_utf8(self.as_bytes()) {
            Ok(text)
                if text
                    .bytes()
                    .all(|b| matches!(b, b' '..=b'~') && !matches!(b, b'(' | b')' | b'\\')) =>
            {
                write!(f, "({text})")
            }
            _ => {
                f.write_str("<")?;

                for byte in self.as_bytes() {
                    write!(f, "{byte:02X}")?;
                }

                f.write_str(">")
            }
        }
    }
}

/// An owned PDF string.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct OwnedString(Vec<u8>);

impl OwnedString {
    /// Create a new string from its bytes.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    /// Return a read-only view of the string.
    pub fn view(&self) -> String<'_> {
        String::new(self.as_bytes())
    }

    /// Return the bytes of the string.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for OwnedString {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl Debug for OwnedString {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Debug::fmt(&self.view(), f)
    }
}

impl Display for OwnedString {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.view(), f)
    }
}

pub(super) fn skip(r: &mut Reader<'_>) -> Option<()> {
    match r.peek_byte()? {
        b'<' => skip_hex(r),
        b'(' => skip_literal(r),
        _ => None,
    }
}

fn skip_hex(r: &mut Reader<'_>) -> Option<()> {
    r.forward_tag(b"<")?;
    while let Some(b) = r.peek_byte() {
        let is_hex = b.is_ascii_hexdigit();
        let is_whitespace = is_white_space_character(b);

        if !is_hex && !is_whitespace {
            break;
        }

        r.read_byte()?;
    }
    r.forward_tag(b">")?;

    Some(())
}

fn read_hex(r: &mut Reader<'_>) -> Option<Vec<u8>> {
    let start = r.offset();
    skip_hex(r)?;
    let end = r.offset();

    let raw = r.range(start + 1..end - 1)?;
    ascii_hex::decode(raw)
}

fn skip_literal(r: &mut Reader<'_>) -> Option<()> {
    r.forward_tag(b"(")?;
    let mut bracket_counter = 1;

    while bracket_counter > 0 {
        let byte = r.read_byte()?;

        match byte {
            b'\\' => {
                let _ = r.read_byte()?;
            }
            b'(' => bracket_counter += 1,
            b')' => bracket_counter -= 1,
            _ => {}
        };
    }

    Some(())
}

fn read_literal<'a>(r: &mut Reader<'a>) -> Option<Cow<'a, [u8]>> {
    let start = r.offset();
    skip_literal(r)?;
    let end = r.offset();

    let data = r.range(start + 1..end - 1)?;

    if !data.iter().any(|b| matches!(b, b'\\' | b'\n' | b'\r')) {
        return Some(Cow::Borrowed(data));
    }

    let mut r = Reader::new(data);
    let mut result = Vec::with_capacity(data.len());

    loop {
        if r.read_eol().is_some() {
            result.push(b'\n');
            continue;
        }

        let Some(byte) = r.read_byte() else {
            break;
        };

        match byte {
            b'\\' => {
                if r.read_eol().is_some() {
                    continue;
                }

                let next = r.read_byte()?;

                if is_octal_digit(next) {
                    let mut code = next - b'0';

                    for _ in 0..2 {
                        let Some(digit) = r.eat(is_octal_digit) else {
                            break;
                        };
                        code = code.wrapping_mul(8).wrapping_add(digit - b'0');
                    }

                    result.push(code);
                } else {
                    match next {
                        b'n' => result.push(0xA),
                        b'r' => result.push(0xD),
                        b't' => result.push(0x9),
                        b'b' => result.push(0x8),
                        b'f' => result.push(0xC),
                        b'(' => result.push(b'('),
                        b')' => result.push(b')'),
                        b'\\' => result.push(b'\\'),
                        _ => result.push(next),
                    }
                }
            }
            b'(' | b')' => result.push(byte),
            other => result.push(other),
        }
    }

    Some(Cow::Owned(result))
}

fn is_octal_digit(byte: u8) -> bool {
    matches!(byte, b'0'..=b'7')
}

#[cfg(test)]
mod tests {
    use crate::object::{FromBytes, String};

    #[test]
    fn display() {
        let normal = String::from_bytes(b"(Hello)").unwrap();
        let binary = String::from_bytes(b"<00FF>").unwrap();

        assert_eq!(format!("{normal}"), "(Hello)");
        assert_eq!(format!("{binary}"), "<00FF>");
    }

    #[test]
    fn hex_string_empty() {
        assert_eq!(String::from_bytes(b"<>").unwrap().as_bytes(), b"");
    }

    #[test]
    fn hex_string_1() {
        assert_eq!(
            String::from_bytes(b"<00010203>").unwrap().as_bytes(),
            &[0x00, 0x01, 0x02, 0x03]
        );
    }

    #[test]
    fn hex_string_2() {
        assert_eq!(
            String::from_bytes(b"<000102034>").unwrap().as_bytes(),
            &[0x00, 0x01, 0x02, 0x03, 0x40]
        );
    }

    #[test]
    fn hex_string_trailing_1() {
        assert_eq!(
            String::from_bytes(b"<000102034>dfgfg4").unwrap().as_bytes(),
            &[0x00, 0x01, 0x02, 0x03, 0x40]
        );
    }

    #[test]
    fn hex_string_trailing_2() {
        assert_eq!(
            String::from_bytes(b"<1  3 4>dfgfg4").unwrap().as_bytes(),
            &[0x13, 0x40]
        );
    }

    #[test]
    fn hex_string_trailing_3() {
        assert_eq!(
            String::from_bytes(b"<1>dfgfg4").unwrap().as_bytes(),
            &[0x10]
        );
    }

    #[test]
    fn hex_string_invalid_1() {
        assert!(String::from_bytes(b"<").is_none());
    }

    #[test]
    fn hex_string_invalid_2() {
        assert!(String::from_bytes(b"34AD").is_none());
    }

    #[test]
    fn literal_string_empty() {
        assert_eq!(String::from_bytes(b"()").unwrap().as_bytes(), b"");
    }

    #[test]
    fn literal_string_1() {
        assert_eq!(
            String::from_bytes(b"(Hi there.)").unwrap().as_bytes(),
            b"Hi there."
        );
    }

    #[test]
    fn literal_string_2() {
        assert!(String::from_bytes(b"(Hi \\777)").is_some());
    }

    #[test]
    fn literal_string_3() {
        assert_eq!(
            String::from_bytes(b"(Hi ) there.)").unwrap().as_bytes(),
            b"Hi "
        );
    }

    #[test]
    fn literal_string_4() {
        assert_eq!(
            String::from_bytes(b"(Hi (()) there)").unwrap().as_bytes(),
            b"Hi (()) there"
        );
    }

    #[test]
    fn literal_string_5() {
        assert_eq!(String::from_bytes(b"(Hi \\()").unwrap().as_bytes(), b"Hi (");
    }

    #[test]
    fn literal_string_6() {
        assert_eq!(
            String::from_bytes(b"(Hi \\\nthere)").unwrap().as_bytes(),
            b"Hi there"
        );
    }

    #[test]
    fn literal_string_7() {
        assert_eq!(
            String::from_bytes(b"(Hi \\05354)").unwrap().as_bytes(),
            b"Hi +54"
        );
    }

    #[test]
    fn literal_string_8() {
        assert_eq!(String::from_bytes(b"(\\3)").unwrap().as_bytes(), b"\x03");
    }

    #[test]
    fn literal_string_9() {
        assert_eq!(String::from_bytes(b"(\\36)").unwrap().as_bytes(), b"\x1e");
    }

    #[test]
    fn literal_string_10() {
        assert_eq!(
            String::from_bytes(b"(\\36ab)").unwrap().as_bytes(),
            b"\x1eab"
        );
    }

    #[test]
    fn literal_string_11() {
        assert_eq!(String::from_bytes(b"(\\00Y)").unwrap().as_bytes(), b"\0Y");
    }

    #[test]
    fn literal_string_12() {
        assert_eq!(String::from_bytes(b"(\\0Y)").unwrap().as_bytes(), b"\0Y");
    }

    #[test]
    fn literal_string_eol() {
        let read = |data: &[u8]| String::from_bytes(data).unwrap().as_bytes().to_vec();

        assert_eq!(read(b"(a\n\nb)"), b"a\n\nb");
        assert_eq!(read(b"(a\r\n\r\nb)"), b"a\n\nb");
        assert_eq!(read(b"(a\r\rb)"), b"a\n\nb");
        assert_eq!(read(b"(a\\\n\nb)"), b"a\nb");
        assert_eq!(read(b"(a\\\r\n\r\nb)"), b"a\nb");
    }

    #[test]
    fn literal_string_octal_overflow() {
        assert_eq!(
            String::from_bytes(b"(\\777\\400)").unwrap().as_bytes(),
            b"\xFF\x00"
        );
    }

    #[test]
    fn literal_string_trailing() {
        assert_eq!(
            String::from_bytes(b"(Hi there.)abcde").unwrap().as_bytes(),
            b"Hi there."
        );
    }

    #[test]
    fn literal_string_invalid() {
        assert_eq!(
            String::from_bytes(b"(Hi \\778)").unwrap().as_bytes(),
            b"Hi \x3F8"
        );
    }

    #[test]
    fn string_1() {
        assert_eq!(
            String::from_bytes(b"(Hi there.)").unwrap().as_bytes(),
            b"Hi there."
        );
    }

    #[test]
    fn string_2() {
        assert_eq!(
            String::from_bytes(b"<00010203>").unwrap().as_bytes(),
            &[0x00, 0x01, 0x02, 0x03]
        );
    }
}
