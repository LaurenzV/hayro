mod arithmetic_decoder;
mod bitplane;
mod build;
mod codestream;
mod decode;
mod idwt;
mod mct;
mod progression;
mod rect;
mod segment;
mod tag_tree;
mod tile;

use super::jp2::ImageBoxes;
use super::jp2::colr::{ColorSpace, ColorSpecificationBox, EnumeratedColorspace};
use crate::error::{FormatError, MarkerError, Result, bail};
use crate::j2c::codestream::markers;
use crate::reader::BitReader;
use crate::{DecodeSettings, Image, resolve_alpha_and_color_space};

use crate::math::{SIMD_WIDTH, SimdBuffer};
pub(crate) use codestream::Header;
pub use decode::DecoderContext;
pub(crate) use decode::decode;

pub(crate) struct ParsedCodestream<'a> {
    pub(crate) header: Header,
    pub(crate) data: &'a [u8],
}

/// Decoded data for one JPEG2000 component.
#[derive(Debug, Clone)]
pub struct ComponentData {
    pub(crate) container: SimdBuffer<{ SIMD_WIDTH }>,
    pub(crate) bit_depth: u8,
    pub(crate) is_signed: bool,
}

impl ComponentData {
    /// The bit depth of this component.
    pub fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    /// Whether the samples of this component are signed.
    pub fn is_signed(&self) -> bool {
        self.is_signed
    }

    /// The decoded samples of this component.
    pub fn samples(&self) -> &[f32] {
        self.container.truncated()
    }

    pub(crate) fn level_shift_and_clamp(&mut self) {
        use crate::math::{Level, dispatch, f32x8};

        let half = (1_u32 << (self.bit_depth - 1)) as f32;
        let (offset, min, max) = if self.is_signed {
            (0.0, -half, half - 1.0)
        } else {
            (half, 0.0, 2.0 * half - 1.0)
        };
        dispatch!(Level::new(), simd => {
            let offset_v = f32x8::splat(simd, offset);
            let min_v = f32x8::splat(simd, min);
            let max_v = f32x8::splat(simd, max);
            for chunk in self.container.as_chunks_mut::<8>().0 {
                let v = f32x8::from_slice(simd, chunk);
                (v + offset_v).max(min_v).min(max_v).store(chunk);
            }
        });
    }

    pub(crate) fn add_dc_offset(&mut self) {
        use crate::math::{Level, dispatch, f32x8};

        let offset = (1_u32 << (self.bit_depth - 1)) as f32;
        dispatch!(Level::new(), simd => {
            let offset_v = f32x8::splat(simd, offset);
            for chunk in self.container.as_chunks_mut::<8>().0 {
                let v = f32x8::from_slice(simd, chunk);
                (v + offset_v).store(chunk);
            }
        });
    }
}

pub(crate) fn parse<'a>(
    stream: &'a [u8],
    settings: &DecodeSettings,
    color_channels: Option<u8>,
) -> Result<Image<'a>> {
    let parsed_codestream = parse_raw(stream, settings)?;
    let header = &parsed_codestream.header;
    let mut boxes = ImageBoxes::default();

    let (color_space, has_alpha) = if let Some(channels) = color_channels {
        let color_space = match channels {
            1 => crate::ColorSpace::Gray,
            3 => crate::ColorSpace::RGB,
            4 => crate::ColorSpace::CMYK,
            num_channels => crate::ColorSpace::Unknown { num_channels },
        };

        (
            color_space,
            header.component_infos.len() == usize::from(channels) + 1,
        )
    } else {
        // Three components with subsampled chroma are practically always YCbCr.
        let subsampling = |c: &codestream::ComponentInfo| {
            (
                c.size_info.horizontal_resolution,
                c.size_info.vertical_resolution,
            )
        };
        let has_subsampled_chroma = matches!(
            header.component_infos.as_slice(),
            [y, cb, cr] if {
                let (y, cb, cr) = (subsampling(y), subsampling(cb), subsampling(cr));

                cb == cr && cb != y && cb.0 >= y.0 && cb.1 >= y.1
            }
        );

        let cs = if header.component_infos.len() < 3 {
            ColorSpace::Enumerated(EnumeratedColorspace::Greyscale)
        } else if has_subsampled_chroma {
            ColorSpace::Enumerated(EnumeratedColorspace::Sycc)
        } else {
            ColorSpace::Enumerated(EnumeratedColorspace::Srgb)
        };

        boxes.color_specification = Some(ColorSpecificationBox { color_space: cs });

        resolve_alpha_and_color_space(&boxes, &parsed_codestream.header, settings)?
    };

    Ok(Image {
        codestream: parsed_codestream.data,
        header: parsed_codestream.header,
        boxes,
        settings: settings.clone(),
        color_space,
        has_alpha,
    })
}

pub(crate) fn parse_raw<'a>(
    stream: &'a [u8],
    settings: &DecodeSettings,
) -> Result<ParsedCodestream<'a>> {
    let mut reader = BitReader::new(stream);

    let marker = reader.read_marker()?;
    if marker != markers::SOC {
        bail!(MarkerError::Expected("SOC"));
    }

    let header = codestream::read_header(&mut reader, settings)?;
    let code_stream_data = reader.tail().ok_or(FormatError::MissingCodestream)?;

    Ok(ParsedCodestream {
        header,
        data: code_stream_data,
    })
}
