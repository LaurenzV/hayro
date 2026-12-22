pub(crate) mod generic;
pub(crate) mod generic_refinement;
pub(crate) mod halftone;
pub(crate) mod pattern;
pub(crate) mod symbol;
pub(crate) mod text;

use crate::error::{DecodeError, FormatError, ParseError, RegionError, Result, bail, err};
use crate::reader::Reader;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CombinationOperator {
    #[default]
    Or,
    And,
    Xor,
    Xnor,
    Replace,
}

impl CombinationOperator {
    fn from_value(value: u8) -> Result<Self> {
        match value & 0x07 {
            0 => Ok(Self::Or),
            1 => Ok(Self::And),
            2 => Ok(Self::Xor),
            3 => Ok(Self::Xnor),
            4 => Ok(Self::Replace),
            _ => err!(RegionError::InvalidCombinationOperator),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Template {
    Template0,
    Template1,
    Template2,
    Template3,
}

impl Template {
    pub(crate) fn context_bits(self) -> usize {
        match self {
            Self::Template0 => 16,
            Self::Template1 => 13,
            Self::Template2 | Self::Template3 => 10,
        }
    }

    pub(crate) fn nominal_at_pixels(self) -> [AdaptiveTemplatePixel; 4] {
        let pixel = |x, y| AdaptiveTemplatePixel { x, y };
        let none = AdaptiveTemplatePixel::default();

        match self {
            Self::Template0 => [pixel(3, -1), pixel(-3, -1), pixel(2, -2), pixel(-2, -2)],
            Self::Template1 => [pixel(3, -1), none, none, none],
            Self::Template2 | Self::Template3 => [pixel(2, -1), none, none, none],
        }
    }

    fn from_byte(value: u8) -> Self {
        match value & 0x03 {
            0 => Self::Template0,
            1 => Self::Template1,
            2 => Self::Template2,
            3 => Self::Template3,
            _ => unreachable!(),
        }
    }

    fn adaptive_template_pixels(self) -> usize {
        match self {
            Self::Template0 => 4,
            Self::Template1 | Self::Template2 | Self::Template3 => 1,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RegionSegmentInfo {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) x_location: i32,
    pub(crate) y_location: i32,
    pub(crate) combination_operator: CombinationOperator,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AdaptiveTemplatePixel {
    pub(crate) x: i16,
    pub(crate) y: i8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefinementTemplate {
    Template0,
    Template1,
}

impl RefinementTemplate {
    fn from_byte(value: u8) -> Self {
        if value & 0x01 == 0 {
            Self::Template0
        } else {
            Self::Template1
        }
    }

    fn context_bits(&self) -> usize {
        match self {
            Self::Template0 => 13,
            Self::Template1 => 10,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RefinementConfig {
    pub(crate) template: RefinementTemplate,
    pub(crate) at_pixels: [AdaptiveTemplatePixel; 2],
}

impl RefinementConfig {
    fn parse(reader: &mut Reader<'_>, template: RefinementTemplate) -> Result<Self> {
        let mut at_pixels = [AdaptiveTemplatePixel::default(); 2];

        if template == RefinementTemplate::Template0 {
            for pixel in &mut at_pixels {
                let x = reader.read_byte().ok_or(ParseError::UnexpectedEof)? as i8;
                let y = reader.read_byte().ok_or(ParseError::UnexpectedEof)? as i8;
                *pixel = AdaptiveTemplatePixel { x: i16::from(x), y };
            }
        }

        Ok(Self {
            template,
            at_pixels,
        })
    }
}

pub(crate) fn ceil_log2(n: u32) -> u32 {
    u32::BITS - n.saturating_sub(1).leading_zeros()
}

fn parse_region_segment_info(reader: &mut Reader<'_>, strict: bool) -> Result<RegionSegmentInfo> {
    let width = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;
    let height = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;
    let x_location = parse_region_location(reader)?;
    let y_location = parse_region_location(reader)?;

    let flags = reader.read_byte().ok_or(ParseError::UnexpectedEof)?;

    let combination_operator = CombinationOperator::from_value(flags)?;

    if flags & 0x08 != 0 {
        bail!(DecodeError::Unsupported);
    }

    if strict && flags & 0xF0 != 0 {
        bail!(FormatError::ReservedBits);
    }

    Ok(RegionSegmentInfo {
        width,
        height,
        x_location,
        y_location,
        combination_operator,
    })
}

fn parse_region_location(reader: &mut Reader<'_>) -> Result<i32> {
    let location = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;

    // Pages are at most `MAX_DIMENSION` wide and high, so saturated locations are still outside.
    Ok(i32::try_from(location).unwrap_or(i32::MAX))
}
