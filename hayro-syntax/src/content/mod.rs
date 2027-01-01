//! PDF content operators.

#[allow(missing_docs)]
pub mod ops;

use crate::content::ops::Instruction;
use crate::object;
use crate::object::name::Name;
use crate::object::skip_stray_token;
use crate::object::{Array, Dict, Number, Object, Origin, Stream};
use crate::reader::Reader;
use crate::trivia::{is_regular_character, is_white_space_character};
use crate::util::find_needle;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::{Debug, Display, Formatter};
use core::ops::Deref;

/// An iterator over the instructions of a content stream.
#[derive(Clone)]
pub struct ContentIter<'a> {
    reader: Reader<'a>,
    stack: Stack<'a>,
    inline_images: InlineImageState,
}

impl<'a> ContentIter<'a> {
    /// Create a new iterator.
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            reader: Reader::new(data),
            stack: Stack::default(),
            inline_images: InlineImageState::default(),
        }
    }

    /// Return the next instruction.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Instruction<'_, 'a>> {
        self.stack.clear();

        let operator =
            read_instruction(&mut self.reader, &mut self.stack, &mut self.inline_images)?;
        let operands = self.stack.0.as_slice();

        Instruction::new(operator, operands).or_else(|| {
            // Abort on invalid path operators to avoid drawing garbage, and skip other operators.
            let is_path_operator =
                matches!(&*operator, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re");

            (!is_path_operator).then_some(Instruction::Unknown(operator, operands))
        })
    }
}

/// A content stream operator.
#[derive(Clone, Copy, PartialEq)]
pub struct Operator<'a>(&'a [u8]);

impl<'a> Operator<'a> {
    fn read(r: &mut Reader<'a>) -> Option<Self> {
        let start = r.offset();
        r.forward_while_1(is_regular_character)?;

        r.range(start..r.offset()).map(Self)
    }
}

impl Debug for Operator<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str(&String::from_utf8_lossy(self.0))
    }
}

impl Display for Operator<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.write_str(&String::from_utf8_lossy(self.0))
    }
}

impl Deref for Operator<'_> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

// `scn` with 32 DeviceN components and a pattern name.
const OPERANDS_THRESHOLD: usize = 33;

#[derive(Clone, Default)]
struct Stack<'a>(Vec<Object<'a>>);

impl<'a> Stack<'a> {
    fn push(&mut self, operand: Object<'a>) -> Option<()> {
        if self.0.len() >= OPERANDS_THRESHOLD {
            return None;
        }

        self.0.push(operand);
        Some(())
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

fn read_instruction<'a>(
    r: &mut Reader<'a>,
    stack: &mut Stack<'a>,
    inline_images: &mut InlineImageState,
) -> Option<Operator<'a>> {
    // Keeps the read position in a register; must be written back before calling out.
    let mut cur = r.clone();

    loop {
        cur.skip_white_spaces_and_comments();

        let Some(first) = cur.peek_byte() else {
            *r = cur;
            return None;
        };

        if matches!(first, b'.' | b'+' | b'-' | b'0'..=b'9') {
            let start = cur.offset();
            match Number::read_simple(&mut cur) {
                Some(number) => {
                    if stack.push(Object::Number(number)).is_none() {
                        *r = cur;
                        return None;
                    }
                    continue;
                }
                None => cur.jump(start),
            }
        }

        match first {
            b'.' | b'+' | b'-' | b'0'..=b'9' | b'/' | b'[' | b'<' | b'(' => {
                *r = cur;
                read_operand(r, stack)?;
                cur = r.clone();
            }
            _ => {
                *r = cur;
                let Some(operator) = Operator::read(r) else {
                    if skip_stray_token(r).is_some() {
                        cur = r.clone();
                        continue;
                    }

                    r.jump_to_end();
                    return None;
                };

                if operator.as_ref() == b"BI" {
                    read_inline_image(r, stack, inline_images)?;
                }

                return Some(operator);
            }
        }
    }
}

fn read_operand<'a>(r: &mut Reader<'a>, stack: &mut Stack<'a>) -> Option<()> {
    // A number glued to regular characters acts as an unknown operator; skip it (issue 994).
    if let Some(object) = Object::read(r, Origin::Content) {
        stack.push(object)
    } else if Operator::read(r).is_some() {
        stack.clear();
        Some(())
    } else {
        None
    }
}

fn read_inline_image<'a>(
    r: &mut Reader<'a>,
    stack: &mut Stack<'a>,
    state: &mut InlineImageState,
) -> Option<()> {
    let dict = Dict::read_inline(r)?;

    // One whitespace after "ID", which ASCIIHexDecode and ASCII85Decode don't need.
    let _ = r.read_white_space();

    let data = r.tail()?;
    let Some(end) = image_end(data, state) else {
        r.jump_to_end();
        return None;
    };

    stack.push(Object::Stream(Stream::new(&data[..end], dict)))?;
    r.read_bytes(end + 2)?;
    r.skip_white_spaces();

    Some(())
}

#[derive(Debug, Clone, Default)]
struct InlineImageState {
    // No later `EI` is followed by content.
    no_end_ahead: bool,
}

fn image_end(data: &[u8], state: &mut InlineImageState) -> Option<usize> {
    let mut first = None;
    let mut first_after_white_space = None;
    let mut pos = 0;

    while let Some(found) = find_needle(&data[pos..], b"EI") {
        let ei = pos + found;
        pos = ei + 2;

        if !is_image_end(data, ei) {
            continue;
        }

        first.get_or_insert(ei);

        if ei > 0 && is_white_space_character(data[ei - 1]) {
            first_after_white_space.get_or_insert(ei);
        }

        if state.no_end_ahead {
            break;
        }

        if follows_content(&data[ei + 2..]) {
            return Some(ei);
        }
    }

    state.no_end_ahead = true;

    first_after_white_space.or(first)
}

fn is_image_end(data: &[u8], pos: usize) -> bool {
    data.get(pos..pos + 2) == Some(b"EI")
        && data
            .get(pos + 2)
            .is_none_or(|b| is_white_space_character(*b))
}

fn follows_content(data: &[u8]) -> bool {
    const WINDOW: usize = 256;

    let truncated = data.len() > WINDOW;
    let data = &data[..data.len().min(WINDOW)];
    let mut i = 0;

    while i < data.len() {
        let b = data[i];

        match b {
            _ if is_white_space_character(b) => i += 1,
            b'%' => {
                while i < data.len() && !matches!(data[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'(' => {
                let mut depth = 0_usize;

                while i < data.len() {
                    match data[i] {
                        b'\\' => i += 1,
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }

                    i += 1;

                    if depth == 0 {
                        break;
                    }
                }
            }
            b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
            b'>' if data.get(i + 1) == Some(&b'>') => i += 2,
            b'<' => {
                i += 1;

                while i < data.len() && data[i] != b'>' {
                    if !data[i].is_ascii_hexdigit() && !is_white_space_character(data[i]) {
                        return false;
                    }

                    i += 1;
                }

                i += 1;
            }
            b'[' | b']' => i += 1,
            b'/' => {
                i += 1;

                while i < data.len() && is_regular_character(data[i]) {
                    i += 1;
                }
            }
            b')' | b'>' | b'{' | b'}' => return false,
            _ if !b.is_ascii() => return false,
            _ => {
                let start = i;

                while i < data.len() && is_regular_character(data[i]) {
                    i += 1;
                }

                let token = &data[start..i];
                let is_number = token
                    .iter()
                    .all(|c| matches!(c, b'0'..=b'9' | b'.' | b'+' | b'-'));
                let is_operator = token.len() <= 3
                    && token
                        .iter()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'*' | b'\'' | b'"'));

                if truncated && i == data.len() && (is_number || is_operator || token.len() < 5) {
                    break;
                }

                match token {
                    b"BI" => return true,
                    b"ID" | b"EI" => return false,
                    b"true" | b"false" | b"null" => {}
                    _ if is_number || is_operator => {}
                    _ => return false,
                }
            }
        }
    }

    true
}

trait Operand<'b, 'a>: Sized {
    fn from_object(object: &'b Object<'a>) -> Option<Self>;
}

impl<'b, 'a> Operand<'b, 'a> for Number {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        match object {
            Object::Number(n) => Some(*n),
            _ => None,
        }
    }
}

impl<'b, 'a> Operand<'b, 'a> for &'b object::String<'a> {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        match object {
            Object::String(s) => Some(s),
            _ => None,
        }
    }
}

impl<'b, 'a> Operand<'b, 'a> for &'b Name<'a> {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        match object {
            Object::Name(n) => Some(n),
            _ => None,
        }
    }
}

impl<'b, 'a> Operand<'b, 'a> for &'b Array<'a> {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        match object {
            Object::Array(a) => Some(a),
            _ => None,
        }
    }
}

impl<'b, 'a> Operand<'b, 'a> for &'b Stream<'a> {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        match object {
            Object::Stream(s) => Some(s),
            _ => None,
        }
    }
}

impl<'b, 'a> Operand<'b, 'a> for &'b Object<'a> {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        Some(object)
    }
}
