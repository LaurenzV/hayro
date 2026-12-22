use crate::filter::predictor;
use crate::object::Dict;
use brotli_decompressor::BrotliDecompress;
use std::io::{Error, Result, Write};

pub(crate) fn decode(mut data: &[u8], params: &Dict<'_>) -> Option<Vec<u8>> {
    let mut output = LimitedOutput(Vec::new());
    BrotliDecompress(&mut data, &mut output).ok()?;

    predictor::apply(output.0, params)
}

struct LimitedOutput(Vec<u8>);

impl Write for LimitedOutput {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        if bytes.len() > MAX_OUTPUT - self.0.len() {
            return Err(Error::other("output limit exceeded"));
        }

        self.0.write(bytes)
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

const MAX_OUTPUT: usize = 1 << 30;
