use crate::bit_reader::BitReader;
use crate::context::{DecoderContext, decode_2d_line};
use crate::{DecodeError, Result, RowSink};

pub(crate) fn decode(
    ctx: &mut DecoderContext<'_>,
    reader: &mut BitReader<'_>,
    sink: &mut impl RowSink,
) -> Result<()> {
    loop {
        ctx.check_cancelled()?;

        // PDF allows EOLs; read at most an EOFB's two, as data after it can look like an EOL.
        let eol_count = if ctx.settings.end_of_block {
            reader.skip_eols_max(2)
        } else {
            reader.skip_eols()
        };

        if ctx.settings.end_of_block && eol_count >= 2 {
            break;
        }

        if ctx.all_rows_decoded() || reader.at_end() {
            break;
        }

        if let Err(e) = decode_2d_line(ctx, reader) {
            if ctx.settings.strict {
                return Err(e);
            }

            if ctx.pixels_decoded > 0 {
                ctx.fill_line_white();
                ctx.next_line(sink);
            }

            if e == DecodeError::UnexpectedEof {
                break;
            }

            return Err(e);
        }

        ctx.next_line(sink);

        if ctx.settings.rows_are_byte_aligned {
            reader.align();
        }
    }

    Ok(())
}
