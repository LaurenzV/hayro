//! Content stream operators.

use crate::content::Operator;
use crate::object;
use crate::object::{Array, Name, Number, Object, Stream};
use alloc::vec::Vec;
use core::fmt::{Display, Formatter};
use core::iter;

macro_rules! operators {
    ($($code:literal => $name:ident $(<$($l:lifetime),+>)? $(($($operands:tt)+))?,)+) => {
        $(define_operator!($name $(<$($l),+>)? $(($($operands)+))?);)+

        #[derive(Debug, PartialEq, Clone)]
        pub enum Instruction<'b, 'a> {
            $($name($name $(<$($l),+>)?),)+
            Unknown(Operator<'a>, &'b [Object<'a>]),
        }

        impl<'b, 'a> Instruction<'b, 'a> {
            #[inline(always)]
            pub(super) fn new(
                operator: Operator<'a>,
                operands: &'b [Object<'a>],
            ) -> Option<Self> {
                Some(match &*operator {
                    $($code => Self::$name(read_operator!(operands, $name $(($($operands)+))?)),)+
                    _ => Self::Unknown(operator, operands),
                })
            }
        }

        impl Display for Instruction<'_, '_> {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                match self {
                    $(Self::$name(operator) => Display::fmt(operator, f),)+
                    Self::Unknown(operator, operands) => {
                        let operands = operands.iter().map(|o| o as &dyn Display);

                        fmt_operator(f, "Unknown", iter::once(operator as _).chain(operands))
                    }
                }
            }
        }
    };
}

macro_rules! define_operator {
    ($name:ident) => {
        #[derive(Debug, PartialEq, Clone)]
        pub struct $name;

        impl Display for $name {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    };
    ($name:ident(..Number)) => {
        #[derive(Debug, PartialEq, Clone)]
        pub struct $name(pub Vec<Number>);

        impl Display for $name {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                fmt_operator(f, stringify!($name), self.0.iter().map(|n| n as &dyn Display))
            }
        }
    };
    ($name:ident<$b:lifetime, $a:lifetime>(..Number, Option<Name>)) => {
        #[derive(Debug, PartialEq, Clone)]
        pub struct $name<$b, $a>(pub Vec<Number>, pub Option<&$b Name<$a>>);

        impl Display for $name<'_, '_> {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                let numbers = self.0.iter().map(|n| n as &dyn Display);
                let name = self.1.iter().map(|n| n as &dyn Display);

                fmt_operator(f, stringify!($name), numbers.chain(name))
            }
        }
    };
    ($name:ident $(<$($l:lifetime),+>)? ($($operand:ident: $ty:ty),+)) => {
        #[derive(Debug, PartialEq, Clone)]
        pub struct $name $(<$($l),+>)? ($(pub $ty),+);

        impl $(<$($l),+>)? Display for $name $(<$($l),+>)? {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                let Self($($operand),+) = self;
                let operands: &[&dyn Display] = &[$($operand),+];

                fmt_operator(f, stringify!($name), operands.iter().copied())
            }
        }
    };
}

macro_rules! read_operator {
    ($operands:ident, $name:ident) => {
        $name
    };
    ($operands:ident, $name:ident(..Number)) => {
        $name(
            $operands
                .iter()
                .map(Operand::from_object)
                .collect::<Option<_>>()?,
        )
    };
    ($operands:ident, $name:ident(..Number, Option<Name>)) => {{
        let (numbers, name) = read_named_color($operands)?;
        $name(numbers, name)
    }};
    ($operands:ident, $name:ident($($operand:ident: $ty:ty),+)) => {{
        // With garbage operands, prefer those closest to the operator.
        let count = [$(stringify!($operand)),+].len();
        let mut operands = $operands[$operands.len().saturating_sub(count)..].iter();
        $(let $operand = Operand::from_object(operands.next()?)?;)+
        $name($($operand),+)
    }};
}

operators! {
    b"BX" => BeginCompatibility,
    b"EX" => EndCompatibility,

    b"q" => SaveState,
    b"Q" => RestoreState,
    b"cm" => Transform(a: Number, b: Number, c: Number, d: Number, e: Number, f: Number),
    b"w" => LineWidth(width: Number),
    b"J" => LineCap(cap: Number),
    b"j" => LineJoin(join: Number),
    b"M" => MiterLimit(limit: Number),
    b"d" => DashPattern<'b, 'a>(array: &'b Array<'a>, phase: Number),
    b"ri" => RenderingIntent<'b, 'a>(intent: &'b Name<'a>),
    b"i" => FlatnessTolerance(flatness: Number),
    b"gs" => SetGraphicsState<'b, 'a>(name: &'b Name<'a>),

    b"m" => MoveTo(x: Number, y: Number),
    b"l" => LineTo(x: Number, y: Number),
    b"c" => CubicTo(x1: Number, y1: Number, x2: Number, y2: Number, x3: Number, y3: Number),
    b"v" => CubicStartTo(x2: Number, y2: Number, x3: Number, y3: Number),
    b"y" => CubicEndTo(x1: Number, y1: Number, x3: Number, y3: Number),
    b"h" => ClosePath,
    b"re" => RectPath(x: Number, y: Number, width: Number, height: Number),

    b"S" => StrokePath,
    b"s" => CloseAndStrokePath,
    b"f" => FillPathNonZero,
    b"F" => FillPathNonZeroCompatibility,
    b"f*" => FillPathEvenOdd,
    b"B" => FillAndStrokeNonZero,
    b"B*" => FillAndStrokeEvenOdd,
    b"b" => CloseFillAndStrokeNonZero,
    b"b*" => CloseFillAndStrokeEvenOdd,
    b"n" => EndPath,

    b"W" => ClipNonZero,
    b"W*" => ClipEvenOdd,

    b"CS" => ColorSpaceStroke<'b, 'a>(name: &'b Name<'a>),
    b"cs" => ColorSpaceNonStroke<'b, 'a>(name: &'b Name<'a>),
    b"SC" => StrokeColor(..Number),
    b"SCN" => StrokeColorNamed<'b, 'a>(..Number, Option<Name>),
    b"sc" => NonStrokeColor(..Number),
    b"scn" => NonStrokeColorNamed<'b, 'a>(..Number, Option<Name>),
    b"G" => StrokeColorDeviceGray(gray: Number),
    b"g" => NonStrokeColorDeviceGray(gray: Number),
    b"RG" => StrokeColorDeviceRgb(r: Number, g: Number, b: Number),
    b"rg" => NonStrokeColorDeviceRgb(r: Number, g: Number, b: Number),
    b"K" => StrokeColorCmyk(c: Number, m: Number, y: Number, k: Number),
    b"k" => NonStrokeColorCmyk(c: Number, m: Number, y: Number, k: Number),

    b"sh" => Shading<'b, 'a>(name: &'b Name<'a>),
    b"Do" => XObject<'b, 'a>(name: &'b Name<'a>),
    b"BI" => InlineImage<'b, 'a>(image: &'b Stream<'a>),

    b"Tc" => CharacterSpacing(spacing: Number),
    b"Tw" => WordSpacing(spacing: Number),
    b"Tz" => HorizontalScaling(scale: Number),
    b"TL" => TextLeading(leading: Number),
    b"Tf" => TextFont<'b, 'a>(name: &'b Name<'a>, size: Number),
    b"Tr" => TextRenderingMode(mode: Number),
    b"Ts" => TextRise(rise: Number),

    b"BT" => BeginText,
    b"ET" => EndText,

    b"Td" => NextLine(x: Number, y: Number),
    b"TD" => NextLineAndSetLeading(x: Number, y: Number),
    b"Tm" => SetTextMatrix(a: Number, b: Number, c: Number, d: Number, e: Number, f: Number),
    b"T*" => NextLineUsingLeading,

    b"Tj" => ShowText<'b, 'a>(text: &'b object::String<'a>),
    b"'" => NextLineAndShowText<'b, 'a>(text: &'b object::String<'a>),
    b"\"" => ShowTextWithParameters<'b, 'a>(
        word_spacing: Number,
        character_spacing: Number,
        text: &'b object::String<'a>
    ),
    b"TJ" => ShowTexts<'b, 'a>(array: &'b Array<'a>),

    b"d0" => ColorGlyph(wx: Number, wy: Number),
    b"d1" => ShapeGlyph(wx: Number, wy: Number, x0: Number, y0: Number, x1: Number, y1: Number),

    b"MP" => MarkedContentPoint<'b, 'a>(tag: &'b Name<'a>),
    b"DP" => MarkedContentPointWithProperties<'b, 'a>(
        tag: &'b Name<'a>,
        properties: &'b Object<'a>
    ),
    b"BMC" => BeginMarkedContent<'b, 'a>(tag: &'b Name<'a>),
    b"BDC" => BeginMarkedContentWithProperties<'b, 'a>(
        tag: &'b Name<'a>,
        properties: &'b Object<'a>
    ),
    b"EMC" => EndMarkedContent,
}

trait Operand<'b, 'a>: Sized {
    fn from_object(object: &'b Object<'a>) -> Option<Self>;
}

impl<'b, 'a> Operand<'b, 'a> for &'b Object<'a> {
    fn from_object(object: &'b Object<'a>) -> Option<Self> {
        Some(object)
    }
}

impl Operand<'_, '_> for Number {
    fn from_object(object: &Object<'_>) -> Option<Self> {
        match object {
            Object::Number(value) => Some(*value),
            _ => None,
        }
    }
}

macro_rules! operand {
    ($($name:ident),*) => {
        $(impl<'b, 'a> Operand<'b, 'a> for &'b object::$name<'a> {
            fn from_object(object: &'b Object<'a>) -> Option<Self> {
                match object {
                    Object::$name(value) => Some(value),
                    _ => None,
                }
            }
        })*
    };
}

operand!(Array, Name, Stream, String);

fn read_named_color<'b, 'a>(
    operands: &'b [Object<'a>],
) -> Option<(Vec<Number>, Option<&'b Name<'a>>)> {
    let mut numbers = Vec::new();
    let mut name = None;

    for operand in operands {
        match operand {
            Object::Number(n) => numbers.push(*n),
            Object::Name(n) => name = Some(n),
            _ => return None,
        }
    }

    Some((numbers, name))
}

fn fmt_operator<'a>(
    f: &mut Formatter<'_>,
    name: &str,
    operands: impl Iterator<Item = &'a dyn Display>,
) -> core::fmt::Result {
    let mut separator = "(";
    f.write_str(name)?;

    for operand in operands {
        write!(f, "{separator}{operand}")?;
        separator = " ";
    }

    if separator == " " {
        f.write_str(")")?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::content::ContentIter;

    fn instructions(content: &[u8]) -> Vec<String> {
        let mut iter = ContentIter::new(content);
        let mut instructions = Vec::new();

        while let Some(instruction) = iter.next() {
            instructions.push(instruction.to_string());
        }

        instructions
    }

    #[test]
    fn graphics_operators() {
        assert_eq!(
            instructions(
                b"1 0 0 -1 0 200 cm /g0 gs 2 w 1 0 0 RG 0 0 10 20 re 10 20 m 180 20 l \
                  30 20 60 40 90 80 c h f"
            ),
            [
                "Transform(1 0 0 -1 0 200)",
                "SetGraphicsState(/g0)",
                "LineWidth(2)",
                "StrokeColorDeviceRgb(1 0 0)",
                "RectPath(0 0 10 20)",
                "MoveTo(10 20)",
                "LineTo(180 20)",
                "CubicTo(30 20 60 40 90 80)",
                "ClosePath",
                "FillPathNonZero",
            ]
        );
    }

    #[test]
    fn colors() {
        assert_eq!(
            instructions(b"0.1 0.2 SC 0.0 scn 1.0 0.5 /Spot SCN"),
            [
                "StrokeColor(0.1 0.2)",
                "NonStrokeColorNamed(0.0)",
                "StrokeColorNamed(1.0 0.5 /Spot)",
            ]
        );
    }

    #[test]
    fn device_n_color_with_pattern() {
        let components = "0.5 ".repeat(32);

        assert_eq!(
            instructions(format!("{components}/P0 scn 0 0 m").as_bytes()),
            [
                format!("NonStrokeColorNamed({components}/P0)"),
                "MoveTo(0 0)".to_string(),
            ]
        );
    }

    #[test]
    fn text() {
        assert_eq!(
            instructions(b"(Hello) Tj <00FF> Tj [(A) -20 (B)] TJ"),
            [
                "ShowText((Hello))",
                "ShowText(<00FF>)",
                "ShowTexts([(A) -20 (B)])",
            ]
        );
    }

    #[test]
    fn marked_content() {
        assert_eq!(
            instructions(b"/A << /B false >> DP /Span << /MCID 0 >> BDC /Span /Name BDC EMC"),
            [
                "MarkedContentPointWithProperties(/A << /B false >>)",
                "BeginMarkedContentWithProperties(/Span << /MCID 0 >>)",
                "BeginMarkedContentWithProperties(/Span /Name)",
                "EndMarkedContent",
            ]
        );
    }

    #[test]
    fn unknown_operators() {
        assert_eq!(
            instructions(b"1 /A foo 2 Tj"),
            ["Unknown(foo 1 /A)", "Unknown(Tj 2)"]
        );
    }

    #[test]
    fn stray_delimiters_between_instructions() {
        assert_eq!(
            instructions(b"(First) Tj (Second) ] Tj ) } { > (Third) Tj"),
            [
                "ShowText((First))",
                "ShowText((Second))",
                "ShowText((Third))"
            ]
        );
    }
}
