use crate::filter::predictor;
use crate::object::Dict;
use brotli_decompressor::BrotliDecompress;

pub(crate) fn decode(mut data: &[u8], params: &Dict<'_>) -> Option<Vec<u8>> {
    // TODO: Limit the size of the output, as tiny streams can decompress to gigabytes.
    let mut decoded = Vec::new();
    BrotliDecompress(&mut data, &mut decoded).ok()?;

    predictor::apply(decoded, params)
}
