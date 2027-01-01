use crate::object::{Dict, Stream};
use crate::reader::Reader;
use crate::trivia::{is_regular_character, is_white_space_character};
use crate::util::find_needle;

pub(super) fn read<'a>(r: &mut Reader<'a>, state: &mut InlineImageState) -> Option<Stream<'a>> {
    let dict = Dict::read_inline(r)?;

    // One whitespace after "ID", which ASCIIHexDecode and ASCII85Decode don't need.
    let _ = r.read_white_space();

    let data = r.tail()?;
    let Some(end) = image_end(data, state) else {
        r.jump_to_end();
        return None;
    };

    r.read_bytes(end + 2)?;
    r.skip_white_spaces();

    Some(Stream::new(dict, &data[..end]))
}

#[derive(Debug, Clone, Default)]
pub(super) struct InlineImageState {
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

#[cfg(test)]
mod tests {
    use crate::content::ContentIter;
    use crate::content::ops::Instruction;

    #[test]
    fn inline_image_without_ei() {
        let mut iter =
            ContentIter::new(b"0 0 1 rg BI /W 2 /H 2 /BPC 8 /CS /G /F /AHx ID 0066CCFF > 0 1 0 rg");

        assert!(matches!(
            iter.next(),
            Some(Instruction::NonStrokeColorDeviceRgb(_))
        ));
        assert!(iter.next().is_none());
    }

    fn parse(content: &[u8]) {
        let mut iter = ContentIter::new(content);

        while iter.next().is_some() {}
    }

    #[test]
    fn many_inline_images_without_end_marker() {
        let content = b"BI /W 1 /H 1 /BPC 8 /CS /G /F /A85 ID ab EI\n".repeat(20_000);

        parse(&content);
    }

    #[test]
    fn many_inline_images_without_valid_end() {
        let content = b"BI /W 1 /H 1 /BPC 8 /CS /G /F /Fl ID \x80 EI \x81\n".repeat(20_000);

        parse(&content);
    }

    #[test]
    fn inline_images_followed_by_comments() {
        let content = b"q BI /W 1 /H 1 /BPC 8 /CS /G ID \x29 EI Q % RECEIVED\n".repeat(40);

        parse(&content);
    }
}
