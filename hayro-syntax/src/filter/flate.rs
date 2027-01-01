use crate::filter::predictor;
use crate::object::Dict;
use alloc::vec::Vec;

pub(crate) fn decode(data: &[u8], params: &Dict<'_>) -> Option<Vec<u8>> {
    let data = zlib_body(data).unwrap_or(data);
    // Broken encoders can refer to data before the start, which should read as zeros.
    let decoded = inflate(data, false)
        .or_else(|_| inflate(data, true))
        .unwrap_or_else(|partial| partial);
    predictor::apply(decoded, params)
}

const WINDOW_SIZE: usize = 32 * 1024;

fn zlib_body(data: &[u8]) -> Option<&[u8]> {
    let [cmf, flg, body @ ..] = data else {
        return None;
    };

    ((cmf & 0x0f) == 0x08
        && (u16::from(*cmf) << 8 | u16::from(*flg)).is_multiple_of(31)
        && (flg & 0x20) == 0)
        .then_some(body)
}

#[cfg(feature = "unsafe")]
fn inflate(mut data: &[u8], zero_window: bool) -> Result<Vec<u8>, Vec<u8>> {
    use zlib_rs::{Inflate, InflateFlush, Status};

    // TODO: Reuse the inflater across streams instead of allocating its state for each one.
    let mut inflate = Inflate::new(false, 15);

    if zero_window {
        inflate.set_dictionary(&alloc::vec![0; WINDOW_SIZE]).ok();
    }

    let mut out = Vec::new();
    let mut written = 0;
    let initial = data.len().clamp(512, WINDOW_SIZE);

    loop {
        out.resize((out.len() * 2).max(initial), 0);

        let (total_in, total_out) = (inflate.total_in(), inflate.total_out());
        let result = inflate.decompress(data, &mut out[written..], InflateFlush::Finish);
        let consumed = (inflate.total_in() - total_in) as usize;
        let produced = (inflate.total_out() - total_out) as usize;
        written += produced;
        data = data.get(consumed..).unwrap_or_default();

        match result {
            Ok(Status::Ok | Status::BufError) if consumed != 0 || produced != 0 => {}
            Ok(_) => {
                out.truncate(written);
                return Ok(out);
            }
            Err(_) => {
                out.truncate(written);
                return Err(out);
            }
        }
    }
}

#[cfg(not(feature = "unsafe"))]
fn inflate(mut data: &[u8], zero_window: bool) -> Result<Vec<u8>, Vec<u8>> {
    use alloc::boxed::Box;
    use alloc::vec;
    use miniz_oxide::inflate::TINFLStatus;
    use miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    use miniz_oxide::inflate::core::{DecompressorOxide, decompress};

    let start = if zero_window { WINDOW_SIZE } else { 0 };
    let mut decompressor = Box::<DecompressorOxide>::default();
    let mut out = vec![0; start];
    let mut written = start;
    let initial = data.len().clamp(512, WINDOW_SIZE);

    loop {
        out.resize((out.len() * 2).max(initial), 0);

        let (status, consumed, produced) = decompress(
            &mut decompressor,
            data,
            &mut out,
            written,
            TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        );
        written += produced;
        data = data.get(consumed..).unwrap_or_default();

        if status != TINFLStatus::HasMoreOutput {
            out.truncate(written);
            out.drain(..start);

            return match status {
                TINFLStatus::Done | TINFLStatus::FailedCannotMakeProgress => Ok(out),
                _ => Err(out),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decode;
    use crate::object::Dict;

    #[test]
    fn decode_flate_zlib() {
        let input = [
            0x78, 0x9c, 0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x7, 0x0, 0x5, 0x8c, 0x1, 0xf5,
        ];

        let decoded = decode(&input, &Dict::default()).unwrap();
        assert_eq!(decoded, b"Hello");
    }

    #[test]
    fn decode_flate() {
        let input = [0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x7, 0x0];

        let decoded = decode(&input, &Dict::default()).unwrap();
        assert_eq!(decoded, b"Hello");
    }
}
