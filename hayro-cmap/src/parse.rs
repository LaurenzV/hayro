use alloc::boxed::Box;
use alloc::vec::Vec;

use hayro_postscript::{Number, Scanner, Token};

#[cfg(feature = "embed-cmaps")]
use crate::bcmap;
use crate::{
    BfRange, CMap, CMapName, CharacterCollection, CidFamily, CidRange, CodespaceRange,
    MAX_NESTING_DEPTH, Metadata, PartitionedRanges, Range, WritingMode,
};

pub(crate) fn parse_inner<'a, F>(data: &[u8], get_cmap: &F, depth: u32) -> Option<CMap>
where
    F: Fn(CMapName<'_>) -> Option<&'a [u8]> + ?Sized,
{
    if depth >= MAX_NESTING_DEPTH {
        return None;
    }

    #[cfg(feature = "embed-cmaps")]
    if data.starts_with(b"bcmap") {
        return bcmap::parse(data, get_cmap, depth);
    }

    parse_text(data, None, &|name| {
        parse_inner(get_cmap(name)?, get_cmap, depth + 1)
    })
}

pub(crate) fn parse_text(
    data: &[u8],
    supplied_base: Option<CMap>,
    get_cmap: &dyn Fn(CMapName<'_>) -> Option<CMap>,
) -> Option<CMap> {
    let mut scanner = Scanner::new(data);
    let mut buf = Vec::new();
    let mut cmap = CMap::empty();

    let mut registry = None;
    let mut ordering = None;
    let mut supplement = None;
    let mut cmap_name = None;
    let mut writing_mode = None;
    let mut last = None;

    while !scanner.at_end() {
        let obj = scanner.parse_token().ok()?;
        let prev = last.replace(obj.clone());

        let Token::Name(name) = &obj else { continue };

        if name.is_literal() {
            match name.as_str() {
                // Some generators emit Registry/Ordering as names instead of strings.
                Some("Registry") => {
                    registry = parse_string_or_name(&mut scanner);
                }
                Some("Ordering") => {
                    ordering = parse_string_or_name(&mut scanner);
                }
                Some("Supplement") => {
                    supplement = parse_integer(&mut scanner).and_then(|n| i32::try_from(n).ok());
                }
                Some("CMapName") => {
                    cmap_name = scanner.parse_name().ok().map(|n| n.as_bytes().to_vec());
                }
                Some("WMode") => {
                    writing_mode = parse_writing_mode(&mut scanner);
                }
                _ => {}
            }
        } else {
            match name.as_str() {
                Some("begincodespacerange") => {
                    parse_codespace_range(&mut scanner, &mut cmap.codespace_ranges, &mut buf)?;
                }
                Some("begincidrange") => {
                    parse_range(&mut scanner, &mut cmap.cid_ranges, &mut buf, "endcidrange")?;
                }
                Some("begincidchar") => {
                    parse_char(&mut scanner, &mut cmap.cid_ranges, &mut buf, "endcidchar")?;
                }
                Some("beginnotdefrange") => {
                    parse_range(
                        &mut scanner,
                        &mut cmap.notdef_ranges,
                        &mut buf,
                        "endnotdefrange",
                    )?;
                }
                Some("beginnotdefchar") => {
                    parse_char(
                        &mut scanner,
                        &mut cmap.notdef_ranges,
                        &mut buf,
                        "endnotdefchar",
                    )?;
                }
                Some("beginbfchar") => {
                    parse_bf_char(&mut scanner, &mut cmap.bf_entries, &mut buf)?;
                }
                Some("beginbfrange") => {
                    parse_bf_range(&mut scanner, &mut cmap.bf_entries, &mut buf)?;
                }
                Some("usecmap") => {
                    let Some(Token::Name(operand)) = prev else {
                        return None;
                    };

                    if !operand.is_literal() {
                        return None;
                    }

                    if supplied_base.is_none() {
                        cmap.base = Some(Box::new(get_cmap(CMapName::from_bytes(
                            operand.as_bytes(),
                        ))?));
                    }
                }
                _ => {}
            }
        }
    }

    // PDFJS-3323 has an invalid CIDSystemInfo, which is ignored.
    let character_collection = if let (Some(registry), Some(ordering), Some(supplement)) =
        (registry, ordering, supplement)
    {
        Some(CharacterCollection {
            family: CidFamily::from_registry_ordering(&registry, &ordering),
            supplement,
        })
    } else {
        None
    };

    cmap.metadata = Metadata {
        character_collection,
        name: cmap_name,
        writing_mode,
    };

    if let Some(base) = supplied_base {
        cmap.base = Some(Box::new(base));
    }

    Some(cmap.finish())
}

fn parse_string_or_name(scanner: &mut Scanner<'_>) -> Option<Vec<u8>> {
    match scanner.parse_token().ok()? {
        Token::String(s) => s.decode().ok(),
        Token::Name(n) => Some(n.as_bytes().to_vec()),
        _ => None,
    }
}

fn parse_integer(scanner: &mut Scanner<'_>) -> Option<i64> {
    match scanner.parse_number().ok()? {
        Number::Integer(n) => Some(n),
        Number::Real(_) => None,
    }
}

fn parse_writing_mode(scanner: &mut Scanner<'_>) -> Option<WritingMode> {
    match parse_integer(scanner)? {
        0 => Some(WritingMode::Horizontal),
        1 => Some(WritingMode::Vertical),
        _ => None,
    }
}

fn parse_codespace_range(
    scanner: &mut Scanner<'_>,
    ranges: &mut Vec<CodespaceRange>,
    buf: &mut Vec<u8>,
) -> Option<()> {
    loop {
        let obj = scanner.parse_token().ok()?;

        if name_matches(&obj, "endcodespacerange") {
            return Some(());
        }

        let low = extract_u32_code(&obj, buf)?;
        let n_bytes = u8::try_from(buf.len()).ok()?;
        let high = read_u32_code(scanner, buf)?;

        if buf.len() != usize::from(n_bytes) {
            return None;
        }

        ranges.push(CodespaceRange {
            number_bytes: n_bytes,
            low,
            high,
        });
    }
}

fn parse_range(
    scanner: &mut Scanner<'_>,
    ranges: &mut PartitionedRanges,
    buf: &mut Vec<u8>,
    end_marker: &str,
) -> Option<()> {
    loop {
        let obj = scanner.parse_token().ok()?;

        if name_matches(&obj, end_marker) {
            return Some(());
        }

        let start = extract_u32_code(&obj, buf)?;
        let byte_len = buf.len();
        let end = read_u32_code(scanner, buf)?;
        let cid_start = u32::try_from(parse_integer(scanner)?).ok()?;

        ranges.push(
            byte_len,
            CidRange {
                range: Range { start, end },
                cid_start,
            },
        );
    }
}

fn parse_char(
    scanner: &mut Scanner<'_>,
    ranges: &mut PartitionedRanges,
    buf: &mut Vec<u8>,
    end_marker: &str,
) -> Option<()> {
    loop {
        let obj = scanner.parse_token().ok()?;

        if name_matches(&obj, end_marker) {
            return Some(());
        }

        let code = extract_u32_code(&obj, buf)?;
        let byte_len = buf.len();
        let cid_start = u32::try_from(parse_integer(scanner)?).ok()?;

        ranges.push(
            byte_len,
            CidRange {
                range: Range {
                    start: code,
                    end: code,
                },
                cid_start,
            },
        );
    }
}

fn parse_bf_char(
    scanner: &mut Scanner<'_>,
    entries: &mut Vec<BfRange>,
    buf: &mut Vec<u8>,
) -> Option<()> {
    loop {
        let obj = scanner.parse_token().ok()?;

        if name_matches(&obj, "endbfchar") {
            return Some(());
        }

        let code = extract_u32_code(&obj, buf)?;
        let dst = scanner.parse_string().ok()?;
        dst.decode_into(buf).ok()?;

        let Some(dst_base) = decode_be(buf) else {
            continue;
        };
        entries.push(BfRange {
            range: Range {
                start: code,
                end: code,
            },
            dst_base,
        });
    }
}

fn parse_bf_range(
    scanner: &mut Scanner<'_>,
    entries: &mut Vec<BfRange>,
    buf: &mut Vec<u8>,
) -> Option<()> {
    loop {
        let obj = scanner.parse_token().ok()?;

        if name_matches(&obj, "endbfrange") {
            return Some(());
        }

        let start = extract_u32_code(&obj, buf)?;
        let end = read_u32_code(scanner, buf)?;

        let next = scanner.parse_token().ok()?;

        match &next {
            Token::String(s) => {
                s.decode_into(buf).ok()?;

                let Some(dst_base) = decode_be(buf) else {
                    continue;
                };
                entries.push(BfRange {
                    range: Range { start, end },
                    dst_base,
                });
            }
            _ if name_matches(&next, "[") => {
                for code in start..=end {
                    let s = scanner.parse_string().ok()?;
                    s.decode_into(buf).ok()?;

                    let Some(dst_base) = decode_be(buf) else {
                        continue;
                    };
                    entries.push(BfRange {
                        range: Range {
                            start: code,
                            end: code,
                        },
                        dst_base,
                    });
                }

                if !name_matches(&scanner.parse_token().ok()?, "]") {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

fn name_matches(obj: &Token<'_>, expected: &str) -> bool {
    matches!(obj, Token::Name(name) if !name.is_literal() && name.as_str() == Some(expected))
}

#[inline]
fn extract_u32_code(obj: &Token<'_>, buf: &mut Vec<u8>) -> Option<u32> {
    let Token::String(s) = obj else { return None };
    s.decode_into(buf).ok()?;
    bytes_to_u32(buf)
}

#[inline]
fn read_u32_code(scanner: &mut Scanner<'_>, buf: &mut Vec<u8>) -> Option<u32> {
    let s = scanner.parse_string().ok()?;
    s.decode_into(buf).ok()?;
    bytes_to_u32(buf)
}

fn decode_be(bytes: &[u8]) -> Option<Vec<u16>> {
    if bytes.is_empty() {
        return None;
    }

    let mut out = Vec::with_capacity(bytes.len().div_ceil(2));
    let mut i = 0;

    // Some files have odd-length bf strings; treat the leading byte as its own unit.
    if !bytes.len().is_multiple_of(2) {
        out.push(u16::from(bytes[0]));
        i = 1;
    }

    while i < bytes.len() {
        out.push(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }

    Some(out)
}

#[inline]
fn bytes_to_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 4 {
        return None;
    }

    let mut val = 0_u32;
    for &b in bytes {
        val = (val << 8) | b as u32;
    }

    Some(val)
}
