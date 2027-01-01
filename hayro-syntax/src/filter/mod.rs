mod ascii_85;
pub(crate) mod ascii_hex;
#[cfg(feature = "brotli")]
mod brotli;
#[cfg(feature = "images")]
mod ccitt;
#[cfg(feature = "images")]
mod dct;
#[cfg(feature = "images")]
mod jbig2;
#[cfg(feature = "images")]
mod jpx;
mod lzw_flate;
mod png;
mod predictor;
mod run_length;

use crate::object::Dict;
use crate::object::Name;
use crate::object::dict::names::*;
use crate::object::stream::{DecodeFailure, FilterResult, ImageDecodeParams};
use crate::sync::Counter;
use core::ops::Deref;

/// A data filter.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Filter {
    /// ASCII hexadecimal encoding.
    AsciiHexDecode,
    /// ASCII base-85 encoding.
    Ascii85Decode,
    /// Lempel-Ziv-Welch (LZW) compression.
    LzwDecode,
    /// DEFLATE compression (zlib/gzip).
    FlateDecode,
    /// Brotli compression.
    BrotliDecode,
    /// Run-length encoding compression.
    RunLengthDecode,
    /// CCITT Group 3 or Group 4 fax compression.
    CcittFaxDecode,
    /// JBIG2 compression for bi-level images.
    Jbig2Decode,
    /// JPEG (DCT) compression.
    DctDecode,
    /// JPEG 2000 compression.
    JpxDecode,
    /// Encryption filter.
    Crypt,
}

/// Limits on how many bytes the data filters of streams may decode to.
///
/// Image filters (DCT, JPX, JBIG2 and CCITT) are not limited.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct DecodeLimits {
    /// The most bytes one filter of a stream may decode to.
    pub max_stream_len: Option<usize>,
    /// The most bytes all filters of all streams of a document may decode to together.
    pub max_total_len: Option<usize>,
}

impl Filter {
    pub(crate) fn from_name(name: Name<'_>) -> Option<Self> {
        match name.deref() {
            ASCII_HEX_DECODE | ASCII_HEX_DECODE_ABBREVIATION => Some(Self::AsciiHexDecode),
            ASCII85_DECODE | ASCII85_DECODE_ABBREVIATION => Some(Self::Ascii85Decode),
            LZW_DECODE | LZW_DECODE_ABBREVIATION => Some(Self::LzwDecode),
            FLATE_DECODE | FLATE_DECODE_ABBREVIATION => Some(Self::FlateDecode),
            BROTLI_DECODE => Some(Self::BrotliDecode),
            RUN_LENGTH_DECODE | RUN_LENGTH_DECODE_ABBREVIATION => Some(Self::RunLengthDecode),
            CCITTFAX_DECODE | CCITTFAX_DECODE_ABBREVIATION => Some(Self::CcittFaxDecode),
            JBIG2_DECODE => Some(Self::Jbig2Decode),
            DCT_DECODE | DCT_DECODE_ABBREVIATION => Some(Self::DctDecode),
            JPX_DECODE => Some(Self::JpxDecode),
            CRYPT => Some(Self::Crypt),
            _ => None,
        }
    }

    pub(crate) fn apply(
        &self,
        data: &[u8],
        params: &Dict<'_>,
        #[cfg_attr(not(feature = "images"), allow(unused))] image_params: &ImageDecodeParams,
        budget: Option<&DecodeBudget>,
        max_len: usize,
    ) -> Result<FilterResult<'static>, DecodeFailure> {
        let limit = budget.map_or(usize::MAX, DecodeBudget::limit).min(max_len);
        let decoded = match self {
            Self::AsciiHexDecode => ascii_hex::decode(data),
            Self::Ascii85Decode => ascii_85::decode(data),
            Self::RunLengthDecode => run_length::decode(data, limit),
            Self::LzwDecode => lzw_flate::lzw::decode(data, params, limit),
            Self::FlateDecode => lzw_flate::flate::decode(data, params, limit),
            #[cfg(feature = "brotli")]
            Self::BrotliDecode => brotli::decode(data, params, limit),
            #[cfg(feature = "images")]
            Self::DctDecode => {
                return dct::decode(data, params, image_params).ok_or(DecodeFailure::ImageDecode);
            }
            #[cfg(feature = "images")]
            Self::CcittFaxDecode => {
                return ccitt::decode(data, params, image_params).ok_or(DecodeFailure::ImageDecode);
            }
            #[cfg(feature = "images")]
            Self::Jbig2Decode => {
                return jbig2::decode(data, params, image_params).ok_or(DecodeFailure::ImageDecode);
            }
            #[cfg(feature = "images")]
            Self::JpxDecode => {
                return jpx::decode(data, image_params).ok_or(DecodeFailure::ImageDecode);
            }
            #[cfg(not(feature = "images"))]
            Self::DctDecode | Self::CcittFaxDecode | Self::Jbig2Decode | Self::JpxDecode => {
                return Err(DecodeFailure::ImageDecode);
            }
            _ => None,
        }
        .ok_or(DecodeFailure::StreamDecode)?;

        if decoded.len() > limit {
            if let Some(budget) = budget {
                budget.exceeded.add(1);
            }

            return Err(DecodeFailure::LimitExceeded);
        }

        if let Some(budget) = budget {
            budget.spend(&decoded);
        }

        Ok(FilterResult::from_data(decoded))
    }
}

#[derive(Debug, Default)]
pub(crate) struct DecodeBudget {
    limits: DecodeLimits,
    used: Counter,
    exceeded: Counter,
}

impl DecodeBudget {
    pub(crate) fn new(limits: DecodeLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    pub(crate) fn exceeded(&self) -> bool {
        self.exceeded.get() != 0
    }

    fn limit(&self) -> usize {
        let total = self
            .limits
            .max_total_len
            .map_or(usize::MAX, |max| max.saturating_sub(self.used.get()));

        self.limits.max_stream_len.unwrap_or(usize::MAX).min(total)
    }

    fn spend(&self, decoded: &[u8]) {
        if self.limits.max_total_len.is_some() {
            self.used.add(decoded.len());
        }
    }
}
