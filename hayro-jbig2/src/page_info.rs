use crate::error::{ParseError, Result};
use crate::reader::Reader;

#[derive(Debug, Clone)]
pub(crate) struct PageInformation {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) default_pixel: bool,
}

pub(crate) fn parse_page_information(reader: &mut Reader<'_>) -> Result<PageInformation> {
    let width = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;
    let height = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;
    reader.skip_bytes(8).ok_or(ParseError::UnexpectedEof)?;
    let flags = reader.read_byte().ok_or(ParseError::UnexpectedEof)?;
    reader.skip_bytes(2).ok_or(ParseError::UnexpectedEof)?;

    Ok(PageInformation {
        width,
        height,
        default_pixel: flags & 0x04 != 0,
    })
}
