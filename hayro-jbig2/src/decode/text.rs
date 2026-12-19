use alloc::vec::Vec;
use core::iter;

use super::generic_refinement;
use super::{
    CombinationOperator, RefinementConfig, RefinementTemplate, RegionSegmentInfo, ceil_log2,
    parse_region_segment_info,
};
use crate::DecodeState;
use crate::arithmetic_decoder::{ArithmeticDecoder, ArithmeticDecoderContext};
use crate::bitmap::Bitmap;
use crate::cancel::{Cancel, WORD_WORK, WorkCounter};
use crate::error::{
    FormatError, HuffmanError, OverflowError, ParseError, Result, SymbolError, bail,
};
use crate::huffman_table::{
    HuffmanTable, TABLE_A, TABLE_F, TABLE_G, TABLE_H, TABLE_I, TABLE_J, TABLE_K, TABLE_L, TABLE_M,
    TABLE_N, TABLE_O, TableLine, TableSelection,
};
use crate::integer_decoder::IntegerDecoder;
use crate::memory::MemoryBudget;
use crate::reader::Reader;
use crate::symbol_id_decoder::SymbolIdDecoder;
use crate::sync::Arc;

pub(crate) fn decode(
    header: &TextRegionHeader<'_>,
    symbols: &[&Arc<Bitmap>],
    referred_tables: &[&HuffmanTable],
    bitmap: &mut Bitmap,
    state: &mut DecodeState<'_>,
) -> Result<()> {
    let num_gr_contexts = header
        .params
        .refinement
        .map_or(0, |refinement| 1 << refinement.template.context_bits());
    state.contexts.clear();
    state
        .contexts
        .resize(num_gr_contexts, ArithmeticDecoderContext::default());

    let mut reader;
    let mut decoder;
    let mut contexts;
    let coding = match &header.coding {
        TextRegionCoding::Huffman {
            table_flags,
            symbol_ids,
        } => {
            reader = Reader::new(header.data);
            TextCoding::Huffman {
                reader: &mut reader,
                tables: TextRegionHuffmanTables::select(*table_flags, referred_tables)?,
                symbol_ids: SymbolIdCodes::Table(symbol_ids),
            }
        }
        TextRegionCoding::Arithmetic => {
            decoder = ArithmeticDecoder::new(header.data);
            contexts = TextRegionContexts::new(ceil_log2(symbols.len() as u32));
            TextCoding::Arithmetic {
                decoder: &mut decoder,
                contexts: &mut contexts,
            }
        }
    };

    decode_with(
        coding,
        state.contexts,
        SymbolBitmaps::new(symbols, &[]),
        &header.params,
        bitmap,
        state.budget,
        state.cancel,
    )
}

pub(crate) fn parse<'a>(
    reader: &mut Reader<'a>,
    num_symbols: u32,
    strict: bool,
) -> Result<TextRegionHeader<'a>> {
    let region_info = parse_region_segment_info(reader, strict)?;

    let flags = reader.read_u16().ok_or(ParseError::UnexpectedEof)?;
    let use_huffman = flags & 0x0001 != 0;
    let use_refinement = flags & 0x0002 != 0;
    let log_strip_size = ((flags >> 2) & 0x03) as u8;
    let reference_corner = ReferenceCorner::from_byte(((flags >> 4) & 0x03) as u8);
    let transposed = flags & 0x0040 != 0;
    let combination_operator = CombinationOperator::from_value(((flags >> 7) & 0x03) as u8)?;
    let default_pixel = flags & 0x0200 != 0;
    let delta_s_offset_raw = ((flags >> 10) & 0x1F) as u8;
    let delta_s_offset = if delta_s_offset_raw & 0x10 != 0 {
        (delta_s_offset_raw | 0xE0) as i8
    } else {
        delta_s_offset_raw as i8
    };
    let refinement_template = RefinementTemplate::from_byte((flags >> 15) as u8);

    let table_flags = if use_huffman {
        let table_flags = reader.read_u16().ok_or(ParseError::UnexpectedEof)?;

        if strict && table_flags & 0x8000 != 0 {
            bail!(FormatError::ReservedBits);
        }

        Some(table_flags)
    } else {
        None
    };

    let refinement = if use_refinement {
        Some(RefinementConfig::parse(reader, refinement_template)?)
    } else {
        None
    };

    let num_instances = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;

    let coding = match table_flags {
        Some(table_flags) => TextRegionCoding::Huffman {
            table_flags,
            symbol_ids: decode_symbol_id_huffman_table(reader, num_symbols)?,
        },
        None => TextRegionCoding::Arithmetic,
    };

    let data = reader.tail().ok_or(ParseError::UnexpectedEof)?;

    Ok(TextRegionHeader {
        region_info,
        default_pixel,
        params: TextRegionParams {
            num_instances,
            log_strip_size,
            reference_corner,
            transposed,
            combination_operator,
            delta_s_offset,
            refinement,
            strict,
        },
        coding,
        data,
    })
}

pub(crate) fn decode_with(
    mut coding: TextCoding<'_, '_>,
    gr_contexts: &mut [ArithmeticDecoderContext],
    symbols: SymbolBitmaps<'_>,
    params: &TextRegionParams,
    region: &mut Bitmap,
    budget: &mut MemoryBudget,
    cancel: Cancel<'_>,
) -> Result<()> {
    let strip_size = 1_u32 << params.log_strip_size;

    let mut strip_t = coding
        .read_strip_delta_t(strip_size)?
        .checked_neg()
        .ok_or(OverflowError::PlacementCoordinate)?;
    let mut first_s: i32 = 0;
    let mut instance_count = 0;
    let mut work = WorkCounter::new();

    while instance_count < params.num_instances {
        let delta_t = coding.read_strip_delta_t(strip_size)?;
        strip_t = strip_t
            .checked_add(delta_t)
            .ok_or(OverflowError::PlacementCoordinate)?;

        let mut first_symbol_in_strip = true;
        let mut current_s = 0;

        loop {
            if coding.is_exhausted() {
                bail!(ParseError::UnexpectedEof);
            }

            work.add(128, cancel)?;

            if first_symbol_in_strip {
                let delta_first_s = coding.read_no_oob(TextInt::FirstS)?;
                first_s = first_s
                    .checked_add(delta_first_s)
                    .ok_or(OverflowError::PlacementCoordinate)?;
                current_s = first_s;
                first_symbol_in_strip = false;
            } else if instance_count == params.num_instances {
                let end_of_strip = coding.read(TextInt::DeltaS);

                if params.strict && end_of_strip?.is_some() {
                    bail!(SymbolError::TooManyInstances);
                }

                break;
            } else {
                let Some(delta_s) = coding.read(TextInt::DeltaS)? else {
                    break;
                };

                current_s = current_s
                    .checked_add(delta_s)
                    .and_then(|v| v.checked_add(params.delta_s_offset as i32))
                    .ok_or(OverflowError::PlacementCoordinate)?;
            }

            let current_t = coding.read_symbol_t(params.log_strip_size)?;
            let symbol_t = strip_t
                .checked_add(current_t)
                .ok_or(OverflowError::PlacementCoordinate)?;

            let symbol_id = coding.read_symbol_id()?;

            let symbol_bitmap = decode_symbol_instance_bitmap(
                &mut coding,
                gr_contexts,
                symbols,
                params,
                symbol_id,
                budget,
                cancel,
            )?;

            let symbol_bitmap_ref: &Bitmap = match &symbol_bitmap {
                SymbolBitmap::Reference(idx) => match symbols.get(*idx) {
                    Some(bitmap) => bitmap,
                    None if params.strict => bail!(SymbolError::OutOfRange),
                    None => {
                        instance_count += 1;
                        continue;
                    }
                },
                SymbolBitmap::Owned(bitmap) => bitmap,
            };
            let symbol_width = symbol_bitmap_ref.width as i32;
            let symbol_height = symbol_bitmap_ref.height as i32;

            if !params.transposed
                && (params.reference_corner == ReferenceCorner::TopRight
                    || params.reference_corner == ReferenceCorner::BottomRight)
            {
                current_s = current_s
                    .checked_add(symbol_width - 1)
                    .ok_or(OverflowError::PlacementCoordinate)?;
            } else if params.transposed
                && (params.reference_corner == ReferenceCorner::BottomLeft
                    || params.reference_corner == ReferenceCorner::BottomRight)
            {
                current_s = current_s
                    .checked_add(symbol_height - 1)
                    .ok_or(OverflowError::PlacementCoordinate)?;
            }

            let symbol_s = current_s;

            let start = |end: i32, size: i32| {
                end.checked_sub(size - 1)
                    .ok_or(OverflowError::PlacementCoordinate)
            };
            let (x, y) = if !params.transposed {
                match params.reference_corner {
                    ReferenceCorner::TopLeft => (symbol_s, symbol_t),
                    ReferenceCorner::TopRight => (start(symbol_s, symbol_width)?, symbol_t),
                    ReferenceCorner::BottomLeft => (symbol_s, start(symbol_t, symbol_height)?),
                    ReferenceCorner::BottomRight => (
                        start(symbol_s, symbol_width)?,
                        start(symbol_t, symbol_height)?,
                    ),
                }
            } else {
                match params.reference_corner {
                    ReferenceCorner::TopLeft => (symbol_t, symbol_s),
                    ReferenceCorner::TopRight => (start(symbol_t, symbol_width)?, symbol_s),
                    ReferenceCorner::BottomLeft => (symbol_t, start(symbol_s, symbol_height)?),
                    ReferenceCorner::BottomRight => (
                        start(symbol_t, symbol_width)?,
                        start(symbol_s, symbol_height)?,
                    ),
                }
            };

            region.combine(symbol_bitmap_ref, x, y, params.combination_operator, cancel)?;
            work.add(
                u64::from(WORD_WORK) * symbol_bitmap_ref.data.len() as u64,
                cancel,
            )?;

            if let SymbolBitmap::Owned(bitmap) = &symbol_bitmap {
                budget.release(bitmap.memory_size());
            }

            if !params.transposed
                && (params.reference_corner == ReferenceCorner::TopLeft
                    || params.reference_corner == ReferenceCorner::BottomLeft)
            {
                current_s = current_s
                    .checked_add(symbol_width - 1)
                    .ok_or(OverflowError::PlacementCoordinate)?;
            } else if params.transposed
                && (params.reference_corner == ReferenceCorner::TopLeft
                    || params.reference_corner == ReferenceCorner::TopRight)
            {
                current_s = current_s
                    .checked_add(symbol_height - 1)
                    .ok_or(OverflowError::PlacementCoordinate)?;
            }

            instance_count += 1;
        }
    }

    Ok(())
}

#[derive(Debug)]
pub(crate) struct TextRegionHeader<'a> {
    pub(crate) region_info: RegionSegmentInfo,
    pub(crate) default_pixel: bool,
    pub(crate) params: TextRegionParams,
    pub(crate) coding: TextRegionCoding,
    pub(crate) data: &'a [u8],
}

#[derive(Debug)]
pub(crate) struct TextRegionParams {
    pub(crate) num_instances: u32,
    pub(crate) log_strip_size: u8,
    pub(crate) reference_corner: ReferenceCorner,
    pub(crate) transposed: bool,
    pub(crate) combination_operator: CombinationOperator,
    pub(crate) delta_s_offset: i8,
    pub(crate) refinement: Option<RefinementConfig>,
    pub(crate) strict: bool,
}

#[derive(Debug)]
pub(crate) enum TextRegionCoding {
    Huffman {
        table_flags: u16,
        symbol_ids: HuffmanTable,
    },
    Arithmetic,
}

pub(crate) enum TextCoding<'a, 'b> {
    Huffman {
        reader: &'a mut Reader<'b>,
        tables: TextRegionHuffmanTables<'a>,
        symbol_ids: SymbolIdCodes<'a>,
    },
    Arithmetic {
        decoder: &'a mut ArithmeticDecoder<'b>,
        contexts: &'a mut TextRegionContexts,
    },
}

impl TextCoding<'_, '_> {
    pub(crate) fn read_no_oob(&mut self, int: TextInt) -> Result<i32> {
        match self {
            Self::Huffman { reader, tables, .. } => tables.get(int).decode_no_oob(reader),
            Self::Arithmetic { decoder, contexts } => contexts
                .get(int)
                .decode(decoder)
                .ok_or(SymbolError::UnexpectedOob.into()),
        }
    }

    pub(crate) fn read_symbol_id(&mut self) -> Result<usize> {
        match self {
            Self::Huffman {
                reader,
                symbol_ids: SymbolIdCodes::Table(table),
                ..
            } => table.decode_no_oob(reader).map(|v| v as usize),
            Self::Huffman {
                reader,
                symbol_ids: SymbolIdCodes::Uniform(len),
                ..
            } => reader
                .read_bits(*len)
                .map(|v| v as usize)
                .ok_or(ParseError::UnexpectedEof.into()),
            Self::Arithmetic { decoder, contexts } => Ok(contexts.iaid.decode(decoder) as usize),
        }
    }

    pub(crate) fn decode_refinement_bitmap(
        &mut self,
        contexts: &mut [ArithmeticDecoderContext],
        refined: &mut Bitmap,
        reference: &Bitmap,
        reference_x_offset: i32,
        reference_y_offset: i32,
        refinement: &RefinementConfig,
        cancel: Cancel<'_>,
    ) -> Result<()> {
        let mut huffman_decoder;
        let decoder = match self {
            Self::Huffman { reader, tables, .. } => {
                let refinement_data_size = tables.refinement_size.decode_no_oob(reader)? as u32;
                reader.align();

                let refinement_data = reader
                    .read_bytes(refinement_data_size as usize)
                    .ok_or(ParseError::UnexpectedEof)?;

                huffman_decoder = ArithmeticDecoder::new(refinement_data);
                &mut huffman_decoder
            }
            Self::Arithmetic { decoder, .. } => &mut **decoder,
        };

        generic_refinement::decode_bitmap(
            decoder,
            contexts,
            refined,
            reference,
            reference_x_offset,
            reference_y_offset,
            refinement,
            false,
            cancel,
        )
    }

    fn is_exhausted(&self) -> bool {
        match self {
            Self::Huffman { .. } => false,
            Self::Arithmetic { decoder, .. } => decoder.is_exhausted(),
        }
    }

    fn read(&mut self, int: TextInt) -> Result<Option<i32>> {
        match self {
            Self::Huffman { reader, tables, .. } => tables.get(int).decode(reader),
            Self::Arithmetic { decoder, contexts } => Ok(contexts.get(int).decode(decoder)),
        }
    }

    fn read_strip_delta_t(&mut self, strip_size: u32) -> Result<i32> {
        self.read_no_oob(TextInt::DeltaT)?
            .checked_mul(strip_size as i32)
            .ok_or(SymbolError::InvalidStripDelta.into())
    }

    fn read_symbol_t(&mut self, log_strip_size: u8) -> Result<i32> {
        if log_strip_size == 0 {
            return Ok(0);
        }

        match self {
            Self::Huffman { reader, .. } => reader
                .read_bits(log_strip_size)
                .ok_or(HuffmanError::InvalidCode.into())
                .map(|v| v as i32),
            Self::Arithmetic { decoder, contexts } => contexts
                .iait
                .decode(decoder)
                .ok_or(SymbolError::UnexpectedOob.into()),
        }
    }

    fn read_refinement_flag(&mut self) -> Result<u8> {
        match self {
            Self::Huffman { reader, .. } => {
                reader.read_bit().ok_or(ParseError::UnexpectedEof.into())
            }
            Self::Arithmetic { decoder, contexts } => Ok(contexts
                .iari
                .decode(decoder)
                .ok_or(SymbolError::UnexpectedOob)?
                as u8),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TextInt {
    FirstS,
    DeltaS,
    DeltaT,
    RefinementWidth,
    RefinementHeight,
    RefinementX,
    RefinementY,
}

pub(crate) struct TextRegionHuffmanTables<'a> {
    pub(crate) first_s: &'a HuffmanTable,
    pub(crate) delta_s: &'a HuffmanTable,
    pub(crate) delta_t: &'a HuffmanTable,
    pub(crate) refinement_width: &'a HuffmanTable,
    pub(crate) refinement_height: &'a HuffmanTable,
    pub(crate) refinement_x: &'a HuffmanTable,
    pub(crate) refinement_y: &'a HuffmanTable,
    pub(crate) refinement_size: &'a HuffmanTable,
}

impl<'a> TextRegionHuffmanTables<'a> {
    fn select(flags: u16, custom_tables: &'a [&'a HuffmanTable]) -> Result<Self> {
        let mut selection = TableSelection::new(flags, custom_tables);
        let refinement_tables = [&TABLE_N, &TABLE_O];

        Ok(Self {
            first_s: selection.select(0, 2, &[&TABLE_F, &TABLE_G])?,
            delta_s: selection.select(2, 2, &[&TABLE_H, &TABLE_I, &TABLE_J])?,
            delta_t: selection.select(4, 2, &[&TABLE_K, &TABLE_L, &TABLE_M])?,
            refinement_width: selection.select(6, 2, &refinement_tables)?,
            refinement_height: selection.select(8, 2, &refinement_tables)?,
            refinement_x: selection.select(10, 2, &refinement_tables)?,
            refinement_y: selection.select(12, 2, &refinement_tables)?,
            refinement_size: selection.select(14, 1, &[&TABLE_A])?,
        })
    }

    fn get(&self, int: TextInt) -> &'a HuffmanTable {
        match int {
            TextInt::FirstS => self.first_s,
            TextInt::DeltaS => self.delta_s,
            TextInt::DeltaT => self.delta_t,
            TextInt::RefinementWidth => self.refinement_width,
            TextInt::RefinementHeight => self.refinement_height,
            TextInt::RefinementX => self.refinement_x,
            TextInt::RefinementY => self.refinement_y,
        }
    }
}

pub(crate) enum SymbolIdCodes<'a> {
    Table(&'a HuffmanTable),
    Uniform(u8),
}

#[derive(Clone, Copy)]
pub(crate) struct SymbolBitmaps<'a> {
    first: &'a [&'a Arc<Bitmap>],
    second: &'a [Arc<Bitmap>],
}

impl<'a> SymbolBitmaps<'a> {
    pub(crate) fn new(first: &'a [&'a Arc<Bitmap>], second: &'a [Arc<Bitmap>]) -> Self {
        Self { first, second }
    }

    fn get(self, index: usize) -> Option<&'a Bitmap> {
        let bitmap = match self.first.get(index) {
            Some(bitmap) => bitmap,
            None => self.second.get(index - self.first.len())?,
        };

        Some(bitmap)
    }
}

pub(crate) struct TextRegionContexts {
    iadt: IntegerDecoder,
    iafs: IntegerDecoder,
    iads: IntegerDecoder,
    iait: IntegerDecoder,
    iaid: SymbolIdDecoder,
    iari: IntegerDecoder,
    iardw: IntegerDecoder,
    iardh: IntegerDecoder,
    iardx: IntegerDecoder,
    iardy: IntegerDecoder,
}

impl TextRegionContexts {
    pub(crate) fn new(symbol_code_length: u32) -> Self {
        Self {
            iadt: IntegerDecoder::new(),
            iafs: IntegerDecoder::new(),
            iads: IntegerDecoder::new(),
            iait: IntegerDecoder::new(),
            iaid: SymbolIdDecoder::new(symbol_code_length),
            iari: IntegerDecoder::new(),
            iardw: IntegerDecoder::new(),
            iardh: IntegerDecoder::new(),
            iardx: IntegerDecoder::new(),
            iardy: IntegerDecoder::new(),
        }
    }

    fn get(&mut self, int: TextInt) -> &mut IntegerDecoder {
        match int {
            TextInt::FirstS => &mut self.iafs,
            TextInt::DeltaS => &mut self.iads,
            TextInt::DeltaT => &mut self.iadt,
            TextInt::RefinementWidth => &mut self.iardw,
            TextInt::RefinementHeight => &mut self.iardh,
            TextInt::RefinementX => &mut self.iardx,
            TextInt::RefinementY => &mut self.iardy,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReferenceCorner {
    BottomLeft,
    TopLeft,
    BottomRight,
    TopRight,
}

impl ReferenceCorner {
    fn from_byte(value: u8) -> Self {
        match value {
            0 => Self::BottomLeft,
            1 => Self::TopLeft,
            2 => Self::BottomRight,
            3 => Self::TopRight,
            _ => unreachable!(),
        }
    }
}

fn decode_symbol_instance_bitmap(
    coding: &mut TextCoding<'_, '_>,
    gr_contexts: &mut [ArithmeticDecoderContext],
    symbols: SymbolBitmaps<'_>,
    params: &TextRegionParams,
    symbol_id: usize,
    budget: &mut MemoryBudget,
    cancel: Cancel<'_>,
) -> Result<SymbolBitmap> {
    let Some(refinement) = &params.refinement else {
        return Ok(SymbolBitmap::Reference(symbol_id));
    };

    if coding.read_refinement_flag()? == 0 {
        return Ok(SymbolBitmap::Reference(symbol_id));
    }

    let reference_bitmap = symbols.get(symbol_id).ok_or(SymbolError::OutOfRange)?;

    let rdw = coding.read_no_oob(TextInt::RefinementWidth)?;
    let rdh = coding.read_no_oob(TextInt::RefinementHeight)?;
    let rdx = coding.read_no_oob(TextInt::RefinementX)?;
    let rdy = coding.read_no_oob(TextInt::RefinementY)?;

    let refined_width = (reference_bitmap.width as i32)
        .checked_add(rdw)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(OverflowError::BitmapDimension)?;
    let refined_height = (reference_bitmap.height as i32)
        .checked_add(rdh)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(OverflowError::BitmapDimension)?;
    let reference_x_offset = rdw
        .div_euclid(2)
        .checked_add(rdx)
        .ok_or(OverflowError::ReferenceOffset)?;
    let reference_y_offset = rdh
        .div_euclid(2)
        .checked_add(rdy)
        .ok_or(OverflowError::ReferenceOffset)?;

    let mut refined_bitmap = Bitmap::new(refined_width, refined_height, budget)?;

    coding.decode_refinement_bitmap(
        gr_contexts,
        &mut refined_bitmap,
        reference_bitmap,
        reference_x_offset,
        reference_y_offset,
        refinement,
        cancel,
    )?;

    Ok(SymbolBitmap::Owned(refined_bitmap))
}

enum SymbolBitmap {
    Reference(usize),
    Owned(Bitmap),
}

fn decode_symbol_id_huffman_table(
    reader: &mut Reader<'_>,
    num_symbols: u32,
) -> Result<HuffmanTable> {
    let mut runcode_lines: Vec<TableLine> = Vec::with_capacity(35);
    for runcode_idx in 0..35 {
        let prefix_length = reader.read_bits(4).ok_or(HuffmanError::InvalidCode)? as u8;
        runcode_lines.push(TableLine::new(runcode_idx, prefix_length, 0));
    }

    let runcode_table = HuffmanTable::build(&runcode_lines)?;
    let mut symbol_code_lengths = Vec::with_capacity(num_symbols as usize);

    while symbol_code_lengths.len() < num_symbols as usize {
        let runcode = runcode_table.decode_no_oob(reader)? as u32;

        match runcode {
            0..=31 => {
                symbol_code_lengths.push(runcode as u8);
            }
            32 => {
                let extra_bits = reader.read_bits(2).ok_or(HuffmanError::InvalidCode)? as usize;
                let repeat = extra_bits + 3;
                let previous_length = *symbol_code_lengths
                    .last()
                    .ok_or(HuffmanError::InvalidCode)?;
                symbol_code_lengths.extend(iter::repeat_n(previous_length, repeat));
            }
            33 => {
                let extra_bits = reader.read_bits(3).ok_or(HuffmanError::InvalidCode)? as usize;
                let repeat = extra_bits + 3;
                symbol_code_lengths.extend(iter::repeat_n(0, repeat));
            }
            34 => {
                let extra_bits = reader.read_bits(7).ok_or(HuffmanError::InvalidCode)? as usize;
                let repeat = extra_bits + 11;
                symbol_code_lengths.extend(iter::repeat_n(0, repeat));
            }
            _ => bail!(HuffmanError::InvalidCode),
        }
    }

    if symbol_code_lengths.len() != num_symbols as usize {
        bail!(HuffmanError::InvalidCode);
    }

    reader.align();

    let symbol_lines: Vec<TableLine> = symbol_code_lengths
        .iter()
        .enumerate()
        .map(|(symbol_idx, &prefix_length)| TableLine::new(symbol_idx as i32, prefix_length, 0))
        .collect();
    HuffmanTable::build(&symbol_lines)
}
