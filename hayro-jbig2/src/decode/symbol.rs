use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::arithmetic_decoder::{ArithmeticDecoder, ArithmeticDecoderContext};
use crate::bitmap::{Bitmap, WORD_BITS};
use crate::cancel::{Cancel, WorkCounter, copy_work, row_mask};
use crate::decode::generic;
use crate::decode::generic::{decode_bitmap_mmr, parse_adaptive_template_pixels};
use crate::decode::text::{
    ReferenceCorner, SymbolBitmaps, SymbolIdCodes, TextCoding, TextInt, TextRegionContexts,
    TextRegionHuffmanTables, TextRegionParams, decode_with,
};
use crate::decode::{
    AdaptiveTemplatePixel, CombinationOperator, RefinementConfig, RefinementTemplate, Template,
    ceil_log2,
};
use crate::error::{
    FormatError, HuffmanError, OverflowError, ParseError, Result, SymbolError, bail,
};
use crate::huffman_table::{
    HuffmanTable, TABLE_A, TABLE_B, TABLE_C, TABLE_D, TABLE_E, TABLE_F, TABLE_H, TABLE_K, TABLE_O,
    TableSelection,
};
use crate::integer_decoder::IntegerDecoder;
use crate::memory::MemoryBudget;
use crate::reader::Reader;
use crate::sync::Arc;

pub(crate) const MAX_SYMBOLS: u32 = 1 << 20;

pub(crate) fn decode(
    header: &SymbolDictionaryHeader<'_>,
    input_symbols: &[&Arc<Bitmap>],
    referred_tables: &[&HuffmanTable],
    input_contexts: Option<&RetainedContexts>,
    budget: &mut MemoryBudget,
    cancel: Cancel<'_>,
) -> Result<SymbolDictionary> {
    let num_new_symbols = header.num_new_symbols;

    let (generic_contexts, refinement_contexts) = initial_contexts(header, input_contexts, budget)?;
    // Also validated for arithmetic coding, which ignores the tables.
    let tables = SymbolHuffmanTables::select(header.flags.table_flags, referred_tables)?;
    let coding = if header.flags.use_huffman {
        SymbolCoding::Huffman {
            reader: Reader::new(header.data),
            tables,
        }
    } else {
        SymbolCoding::Arithmetic {
            decoder: ArithmeticDecoder::new(header.data),
            integers: SymbolIntegerDecoders::new(budget)?,
            text_contexts: None,
        }
    };

    let mut ctx = SymbolDecodeContext {
        header,
        coding,
        generic_contexts,
        refinement_contexts,
        symbols: Symbols::new(input_symbols),
        symbol_widths: Vec::new(),
        height_class_first_symbol: 0,
        symbols_decoded_count: 0,
        total_width: 0,
        height_class_height: 0,
        budget,
        cancel,
    };

    let mut remaining_empty_height_classes = num_new_symbols;

    let mut work = WorkCounter::new();

    while ctx.symbols_decoded_count < num_new_symbols {
        work.add(64, cancel)?;

        let height_class_delta = ctx
            .coding
            .read(SymbolInteger::HeightClassDelta)?
            .ok_or(SymbolError::UnexpectedOob)?;

        ctx.height_class_height = ctx
            .height_class_height
            .checked_add_signed(height_class_delta)
            .ok_or(OverflowError::BitmapDimension)?;

        let mut symbol_width: u32 = 0;
        ctx.total_width = 0;
        ctx.height_class_first_symbol = ctx.symbols_decoded_count;

        while let Some(width_delta) = ctx.coding.read(SymbolInteger::SymbolWidthDelta)? {
            // Prevent infinite loop for invalid files.
            if ctx.symbols_decoded_count >= num_new_symbols {
                bail!(SymbolError::TooManySymbols);
            }

            work.add(64, cancel)?;

            symbol_width = symbol_width
                .checked_add_signed(width_delta)
                .ok_or(OverflowError::BitmapDimension)?;
            ctx.total_width = ctx
                .total_width
                .checked_add(symbol_width)
                .ok_or(OverflowError::BitmapDimension)?;

            if !ctx.header.flags.use_huffman || ctx.header.flags.use_refagg {
                work.add(
                    u64::from(symbol_width) * u64::from(ctx.height_class_height),
                    cancel,
                )?;
            }

            if ctx.header.flags.use_refagg {
                let symbol = decode_refinement_aggregation_bitmap(&mut ctx, symbol_width)?;
                ctx.symbols.push(symbol, ctx.budget)?;
            } else {
                match &mut ctx.coding {
                    SymbolCoding::Huffman { .. } => {
                        ctx.budget.push(&mut ctx.symbol_widths, symbol_width)?;
                    }
                    SymbolCoding::Arithmetic { decoder, .. } => {
                        let mut region =
                            Bitmap::new(symbol_width, ctx.height_class_height, ctx.budget)?;
                        generic::decode_bitmap_arithmetic_coding(
                            &mut region,
                            decoder,
                            &mut ctx.generic_contexts,
                            ctx.header.flags.template,
                            false,
                            &ctx.header.adaptive_template_pixels,
                            cancel,
                        )?;

                        ctx.symbols.push(region, ctx.budget)?;
                    }
                }
            }

            ctx.symbols_decoded_count += 1;
        }

        if ctx.symbols_decoded_count == ctx.height_class_first_symbol {
            remaining_empty_height_classes = remaining_empty_height_classes
                .checked_sub(1)
                .ok_or(SymbolError::Invalid)?;
        }

        if !ctx.header.flags.use_refagg
            && let SymbolCoding::Huffman { reader, tables } = &mut ctx.coding
        {
            let collective_bitmap = decode_collective_bitmap(
                reader,
                tables.collective_bitmap_size,
                ctx.total_width,
                ctx.height_class_height,
                ctx.header.strict,
                ctx.budget,
                cancel,
            )?;
            split_collective_bitmap(&mut ctx, &collective_bitmap)?;
            ctx.budget.release(collective_bitmap.memory_size());
        }
    }

    let exported = export_symbols(&mut ctx)?;

    let retained_contexts = if ctx.header.flags.bitmap_context_retained {
        ctx.budget.retain(
            (ctx.generic_contexts.len() + ctx.refinement_contexts.len())
                * size_of::<ArithmeticDecoderContext>(),
        );
        Some(RetainedContexts {
            template: ctx.header.flags.template,
            refinement_template: ctx.header.refinement.template,
            generic_region: ctx.generic_contexts,
            refinement_region: ctx.refinement_contexts,
        })
    } else {
        None
    };

    Ok(SymbolDictionary {
        exported_symbols: exported,
        retained_contexts,
    })
}

pub(crate) fn parse<'a>(
    reader: &mut Reader<'a>,
    strict: bool,
) -> Result<SymbolDictionaryHeader<'a>> {
    let flags_word = reader.read_u16().ok_or(ParseError::UnexpectedEof)?;

    if strict && flags_word & 0xE000 != 0 {
        bail!(FormatError::ReservedBits);
    }

    let use_huffman = flags_word & 0x0001 != 0;
    let use_refagg = flags_word & 0x0002 != 0;
    let bitmap_context_used = flags_word & 0x0100 != 0;
    let bitmap_context_retained = flags_word & 0x0200 != 0;
    let template = Template::from_byte((flags_word >> 10) as u8);
    let refinement_template = RefinementTemplate::from_byte((flags_word >> 12) as u8);

    let flags = SymbolDictionaryFlags {
        use_huffman,
        use_refagg,
        table_flags: flags_word,
        bitmap_context_used,
        bitmap_context_retained,
        template,
    };

    let at_pixels = if !use_huffman {
        parse_adaptive_template_pixels(reader, template)?
    } else {
        [AdaptiveTemplatePixel::default(); 4]
    };

    let refinement = if use_refagg {
        RefinementConfig::parse(reader, refinement_template)?
    } else {
        RefinementConfig {
            template: refinement_template,
            at_pixels: [AdaptiveTemplatePixel::default(); 2],
        }
    };
    let num_exported_symbols = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;
    let num_new_symbols = reader.read_u32().ok_or(ParseError::UnexpectedEof)?;

    if num_exported_symbols > MAX_SYMBOLS || num_new_symbols > MAX_SYMBOLS {
        bail!(OverflowError::SymbolCount)
    }

    let data = reader.tail().ok_or(ParseError::UnexpectedEof)?;

    Ok(SymbolDictionaryHeader {
        flags,
        adaptive_template_pixels: at_pixels,
        refinement,
        num_exported_symbols,
        num_new_symbols,
        data,
        strict,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct SymbolDictionary {
    pub(crate) exported_symbols: Vec<Arc<Bitmap>>,
    pub(crate) retained_contexts: Option<RetainedContexts>,
}

#[derive(Debug, Clone)]
pub(crate) struct RetainedContexts {
    pub(crate) template: Template,
    pub(crate) refinement_template: RefinementTemplate,
    pub(crate) generic_region: Vec<ArithmeticDecoderContext>,
    pub(crate) refinement_region: Vec<ArithmeticDecoderContext>,
}

#[derive(Debug, Clone)]
pub(crate) struct SymbolDictionaryHeader<'a> {
    pub(crate) flags: SymbolDictionaryFlags,
    pub(crate) adaptive_template_pixels: [AdaptiveTemplatePixel; 4],
    pub(crate) refinement: RefinementConfig,
    pub(crate) num_exported_symbols: u32,
    pub(crate) num_new_symbols: u32,
    pub(crate) data: &'a [u8],
    pub(crate) strict: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SymbolDictionaryFlags {
    pub(crate) use_huffman: bool,
    pub(crate) use_refagg: bool,
    pub(crate) table_flags: u16,
    pub(crate) bitmap_context_used: bool,
    pub(crate) bitmap_context_retained: bool,
    pub(crate) template: Template,
}

fn initial_contexts(
    header: &SymbolDictionaryHeader<'_>,
    input_contexts: Option<&RetainedContexts>,
    budget: &mut MemoryBudget,
) -> Result<(Vec<ArithmeticDecoderContext>, Vec<ArithmeticDecoderContext>)> {
    let flags = &header.flags;
    let (generic, refinement) = if flags.bitmap_context_used {
        let ctx = input_contexts.ok_or(SymbolError::Invalid)?;
        if ctx.template != flags.template || ctx.refinement_template != header.refinement.template {
            bail!(SymbolError::Invalid);
        }
        (
            ctx.generic_region.as_slice(),
            ctx.refinement_region.as_slice(),
        )
    } else {
        (&[][..], &[][..])
    };

    let mut contexts =
        |input: &[ArithmeticDecoderContext], needed: bool, count: usize| -> Result<_> {
            if !needed && (input.is_empty() || !flags.bitmap_context_retained) {
                return Ok(Vec::new());
            }
            budget.charge(count * size_of::<ArithmeticDecoderContext>())?;
            Ok(if input.is_empty() {
                vec![ArithmeticDecoderContext::default(); count]
            } else {
                input.to_vec()
            })
        };
    Ok((
        contexts(
            generic,
            !flags.use_huffman && !flags.use_refagg,
            1 << flags.template.context_bits(),
        )?,
        contexts(
            refinement,
            flags.use_refagg,
            1 << header.refinement.template.context_bits(),
        )?,
    ))
}

fn decode_refinement_aggregation_bitmap(
    ctx: &mut SymbolDecodeContext<'_>,
    symbol_width: u32,
) -> Result<Bitmap> {
    let aggregation_instance_count = ctx
        .coding
        .read(SymbolInteger::AggregationInstanceCount)?
        .ok_or(SymbolError::UnexpectedOob)?;

    if aggregation_instance_count == 1 {
        decode_refinement_bitmap(ctx, symbol_width)
    } else if aggregation_instance_count > 1 {
        decode_aggregation_bitmap(ctx, symbol_width, aggregation_instance_count as u32)
    } else {
        bail!(SymbolError::Invalid)
    }
}

fn decode_refinement_bitmap(
    ctx: &mut SymbolDecodeContext<'_>,
    symbol_width: u32,
) -> Result<Bitmap> {
    let symbol_code_length = ceil_log2(ctx.total_symbols());
    let mut coding = ctx.coding.text_coding(symbol_code_length, ctx.budget)?;

    let symbol_id = coding.read_symbol_id()?;
    let refinement_x_offset = coding.read_no_oob(TextInt::RefinementX)?;
    let refinement_y_offset = coding.read_no_oob(TextInt::RefinementY)?;

    let reference_region = ctx.symbols.get(symbol_id).ok_or(SymbolError::OutOfRange)?;
    let mut region = Bitmap::new(symbol_width, ctx.height_class_height, ctx.budget)?;

    coding.decode_refinement_bitmap(
        &mut ctx.refinement_contexts,
        &mut region,
        reference_region,
        refinement_x_offset,
        refinement_y_offset,
        &ctx.header.refinement,
        ctx.cancel,
    )?;

    Ok(region)
}

fn decode_aggregation_bitmap(
    ctx: &mut SymbolDecodeContext<'_>,
    symbol_width: u32,
    aggregation_instance_count: u32,
) -> Result<Bitmap> {
    let symbol_code_length = ceil_log2(ctx.total_symbols());

    let params = TextRegionParams {
        num_instances: aggregation_instance_count,
        log_strip_size: 0,
        reference_corner: ReferenceCorner::TopLeft,
        transposed: false,
        combination_operator: CombinationOperator::Or,
        delta_s_offset: 0,
        refinement: Some(ctx.header.refinement),
        strict: ctx.header.strict,
    };

    let mut bitmap = Bitmap::new(symbol_width, ctx.height_class_height, ctx.budget)?;
    decode_with(
        ctx.coding.text_coding(symbol_code_length, ctx.budget)?,
        &mut ctx.refinement_contexts,
        SymbolBitmaps::new(ctx.symbols.input, &ctx.symbols.new),
        &params,
        &mut bitmap,
        ctx.budget,
        ctx.cancel,
    )?;
    Ok(bitmap)
}

fn decode_collective_bitmap(
    reader: &mut Reader<'_>,
    bitmap_size_table: &HuffmanTable,
    width: u32,
    height: u32,
    strict: bool,
    budget: &mut MemoryBudget,
    cancel: Cancel<'_>,
) -> Result<Bitmap> {
    let bitmap_size = bitmap_size_table
        .decode(reader)?
        .ok_or(HuffmanError::UnexpectedOob)?;
    let bitmap_size = u32::try_from(bitmap_size).map_err(|_| OverflowError::BitmapDimension)?;

    reader.align();

    if bitmap_size == 0 {
        let row_bytes = width.div_ceil(8) as usize;
        let data = row_bytes
            .checked_mul(height as usize)
            .and_then(|len| reader.read_bytes(len))
            .ok_or(ParseError::UnexpectedEof)?;

        let mut bitmap = Bitmap::new(width, height, budget)?;
        let check_mask = row_mask(width);

        for y in 0..height {
            if y & check_mask == check_mask {
                cancel.check()?;
            }

            let row = &data[y as usize * row_bytes..][..row_bytes];
            for (byte_x, byte) in row.iter().enumerate() {
                for bit in 0..8 {
                    let x = byte_x as u32 * 8 + bit;
                    if x < width {
                        let pixel = (byte >> (7 - bit)) & 1;
                        bitmap.set_pixel(x, y, pixel);
                    }
                }
            }
        }

        Ok(bitmap)
    } else {
        let bitmap_data = reader
            .read_bytes(bitmap_size as usize)
            .ok_or(ParseError::UnexpectedEof)?;

        let mut bitmap = Bitmap::new(width, height, budget)?;
        decode_bitmap_mmr(&mut bitmap, bitmap_data, strict, cancel)?;
        Ok(bitmap)
    }
}

fn split_collective_bitmap(
    ctx: &mut SymbolDecodeContext<'_>,
    collective_bitmap: &Bitmap,
) -> Result<()> {
    let mut x_offset: u32 = 0;
    let mut work = WorkCounter::new();

    for symbol_width in ctx.symbol_widths.drain(..) {
        work.add(
            u64::from(copy_work(symbol_width).max(1)) * u64::from(ctx.height_class_height),
            ctx.cancel,
        )?;
        let mut symbol = Bitmap::new(symbol_width, ctx.height_class_height, ctx.budget)?;

        for y in 0..ctx.height_class_height {
            let src_bit_offset = x_offset % WORD_BITS;
            let src_word_start = x_offset / WORD_BITS;
            let dest_row = (y * symbol.stride) as usize;

            for w in 0..symbol.stride {
                let sw = src_word_start + w;
                let src1 = collective_bitmap.get_word(y, sw);
                let word = if src_bit_offset == 0 {
                    src1
                } else {
                    let src2 = collective_bitmap.get_word(y, sw + 1);
                    (src1 << src_bit_offset) | (src2 >> (WORD_BITS - src_bit_offset))
                };
                symbol.data[dest_row + w as usize] = word;
            }

            let trailing = symbol_width % WORD_BITS;
            if trailing != 0 && symbol.stride > 0 {
                let last = dest_row + (symbol.stride - 1) as usize;
                symbol.data[last] &= !0 << (WORD_BITS - trailing);
            }
        }

        ctx.symbols.push(symbol, ctx.budget)?;
        x_offset = x_offset
            .checked_add(symbol_width)
            .ok_or(OverflowError::Index)?;
    }

    Ok(())
}

fn export_symbols(ctx: &mut SymbolDecodeContext<'_>) -> Result<Vec<Arc<Bitmap>>> {
    let total_symbols = ctx.total_symbols();

    let mut read_run_length = || -> Result<u32> {
        let value = ctx
            .coding
            .read(SymbolInteger::ExportRunLength)?
            .ok_or(HuffmanError::UnexpectedOob)?;

        u32::try_from(value).map_err(|_| HuffmanError::InvalidCode.into())
    };
    let exported_len = ctx.header.num_exported_symbols.min(total_symbols) as usize;
    let mut retained = exported_len * size_of::<Arc<Bitmap>>();
    ctx.budget.charge(retained)?;
    let mut exported = Vec::with_capacity(exported_len);
    let mut index: u32 = 0;
    let mut should_export = false;
    let mut remaining_runs = total_symbols.saturating_mul(2).saturating_add(2);

    while index < total_symbols {
        remaining_runs = remaining_runs.checked_sub(1).ok_or(SymbolError::Invalid)?;
        let run_length = read_run_length()?;

        let end_index = index.checked_add(run_length).ok_or(OverflowError::Index)?;
        if end_index > total_symbols {
            bail!(SymbolError::OutOfRange);
        }

        if should_export {
            if run_length as usize > exported_len - exported.len() {
                bail!(SymbolError::NoSymbols);
            }
            for symbol_idx in index..end_index {
                let symbol = ctx
                    .symbols
                    .get(symbol_idx as usize)
                    .ok_or(SymbolError::OutOfRange)?;
                if symbol_idx >= ctx.symbols.input_count() {
                    retained += SYMBOL_HEADER + symbol.memory_size();
                }

                exported.push(Arc::clone(symbol));
            }
        }

        index = end_index;
        should_export = !should_export;
    }

    if exported.len() != ctx.header.num_exported_symbols as usize {
        bail!(SymbolError::NoSymbols);
    }

    ctx.budget.retain(retained);
    Ok(exported)
}

struct SymbolDecodeContext<'a> {
    header: &'a SymbolDictionaryHeader<'a>,
    coding: SymbolCoding<'a>,
    generic_contexts: Vec<ArithmeticDecoderContext>,
    refinement_contexts: Vec<ArithmeticDecoderContext>,
    symbols: Symbols<'a>,
    budget: &'a mut MemoryBudget,
    cancel: Cancel<'a>,
    symbol_widths: Vec<u32>,
    height_class_first_symbol: u32,
    symbols_decoded_count: u32,
    total_width: u32,
    height_class_height: u32,
}

impl SymbolDecodeContext<'_> {
    fn total_symbols(&self) -> u32 {
        self.symbols.input_count() + self.header.num_new_symbols
    }
}

enum SymbolCoding<'a> {
    Huffman {
        reader: Reader<'a>,
        tables: SymbolHuffmanTables<'a>,
    },
    Arithmetic {
        decoder: ArithmeticDecoder<'a>,
        integers: SymbolIntegerDecoders,
        text_contexts: Option<Box<TextRegionContexts>>,
    },
}

impl<'a> SymbolCoding<'a> {
    fn read(&mut self, integer: SymbolInteger) -> Result<Option<i32>> {
        match self {
            Self::Huffman { reader, tables } => tables.get(integer).decode(reader),
            Self::Arithmetic {
                decoder, integers, ..
            } => Ok(integers.get(integer).decode(decoder)),
        }
    }

    fn text_coding(
        &mut self,
        symbol_code_length: u32,
        budget: &mut MemoryBudget,
    ) -> Result<TextCoding<'_, 'a>> {
        Ok(match self {
            Self::Huffman { reader, .. } => TextCoding::Huffman {
                reader,
                tables: TextRegionHuffmanTables {
                    first_s: &TABLE_F,
                    delta_s: &TABLE_H,
                    delta_t: &TABLE_K,
                    refinement_width: &TABLE_O,
                    refinement_height: &TABLE_O,
                    refinement_x: &TABLE_O,
                    refinement_y: &TABLE_O,
                    refinement_size: &TABLE_A,
                },
                symbol_ids: SymbolIdCodes::Uniform(symbol_code_length.max(1) as u8),
            },
            Self::Arithmetic {
                decoder,
                text_contexts,
                ..
            } => {
                let contexts = match text_contexts {
                    Some(contexts) => contexts,
                    None => {
                        budget.charge(size_of::<TextRegionContexts>())?;
                        text_contexts.insert(Box::new(TextRegionContexts::new(
                            symbol_code_length,
                            budget,
                        )?))
                    }
                };
                TextCoding::Arithmetic { decoder, contexts }
            }
        })
    }
}

#[derive(Clone, Copy)]
enum SymbolInteger {
    HeightClassDelta,
    SymbolWidthDelta,
    ExportRunLength,
    AggregationInstanceCount,
}

struct SymbolHuffmanTables<'a> {
    height_class_delta: &'a HuffmanTable,
    symbol_width_delta: &'a HuffmanTable,
    collective_bitmap_size: &'a HuffmanTable,
    aggregation_instance_count: &'a HuffmanTable,
}

impl<'a> SymbolHuffmanTables<'a> {
    fn select(flags: u16, custom_tables: &'a [&'a HuffmanTable]) -> Result<Self> {
        let mut selection = TableSelection::new(flags, custom_tables);

        Ok(Self {
            height_class_delta: selection.select(2, 2, &[&TABLE_D, &TABLE_E])?,
            symbol_width_delta: selection.select(4, 2, &[&TABLE_B, &TABLE_C])?,
            collective_bitmap_size: selection.select(6, 1, &[&TABLE_A])?,
            aggregation_instance_count: selection.select(7, 1, &[&TABLE_A])?,
        })
    }

    fn get(&self, integer: SymbolInteger) -> &'a HuffmanTable {
        match integer {
            SymbolInteger::HeightClassDelta => self.height_class_delta,
            SymbolInteger::SymbolWidthDelta => self.symbol_width_delta,
            SymbolInteger::ExportRunLength => &TABLE_A,
            SymbolInteger::AggregationInstanceCount => self.aggregation_instance_count,
        }
    }
}

struct SymbolIntegerDecoders {
    height_class_delta: IntegerDecoder,
    symbol_width_delta: IntegerDecoder,
    export_run_length: IntegerDecoder,
    aggregation_instance_count: IntegerDecoder,
}

impl SymbolIntegerDecoders {
    fn new(budget: &mut MemoryBudget) -> Result<Self> {
        Ok(Self {
            height_class_delta: IntegerDecoder::new(budget)?,
            symbol_width_delta: IntegerDecoder::new(budget)?,
            export_run_length: IntegerDecoder::new(budget)?,
            aggregation_instance_count: IntegerDecoder::new(budget)?,
        })
    }

    fn get(&mut self, integer: SymbolInteger) -> &mut IntegerDecoder {
        match integer {
            SymbolInteger::HeightClassDelta => &mut self.height_class_delta,
            SymbolInteger::SymbolWidthDelta => &mut self.symbol_width_delta,
            SymbolInteger::ExportRunLength => &mut self.export_run_length,
            SymbolInteger::AggregationInstanceCount => &mut self.aggregation_instance_count,
        }
    }
}

const SYMBOL_HEADER: usize = 2 * size_of::<usize>();

struct Symbols<'a> {
    input: &'a [&'a Arc<Bitmap>],
    new: Vec<Arc<Bitmap>>,
}

impl<'a> Symbols<'a> {
    fn new(input: &'a [&'a Arc<Bitmap>]) -> Self {
        Self {
            input,
            new: Vec::new(),
        }
    }

    fn push(&mut self, symbol: Bitmap, budget: &mut MemoryBudget) -> Result<()> {
        budget.charge(SYMBOL_HEADER)?;
        budget.push(&mut self.new, Arc::new(symbol))
    }

    fn input_count(&self) -> u32 {
        self.input.len() as u32
    }

    fn get(&self, index: usize) -> Option<&Arc<Bitmap>> {
        if index < self.input.len() {
            Some(self.input[index])
        } else {
            self.new.get(index - self.input.len())
        }
    }
}
