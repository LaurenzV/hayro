//! Content stream operators.

use crate::content::{Instruction, Operand, Operator};
use crate::object;
use crate::object::{Array, Name, Number, Object, Stream};
use core::fmt::{Display, Formatter};
use smallvec::{SmallVec, smallvec};

const INLINE_COLOR_COMPONENTS: usize = 4;

macro_rules! operators {
    ($($code:literal => $name:ident $(<$($l:lifetime),+>)? $(($($operands:tt)+))?,)+) => {
        $(define_operator!($name $(<$($l),+>)? $(($($operands)+))?);)+

        #[derive(Debug, PartialEq, Clone)]
        pub enum TypedInstruction<'b, 'a> {
            $($name($name $(<$($l),+>)?),)+
            Fallback(&'b Operator<'a>),
        }

        impl<'b, 'a> TypedInstruction<'b, 'a> {
            #[inline(always)]
            pub(crate) fn dispatch(instruction: &Instruction<'b, 'a>) -> Option<Self> {
                let operands = instruction.operands.as_slice();

                Some(match instruction.operator.as_ref() {
                    $($code => Self::$name(read_operator!(operands, $name $(($($operands)+))?)),)+
                    _ => Self::Fallback(instruction.operator),
                })
            }
        }

        impl Display for TypedInstruction<'_, '_> {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                match self {
                    $(Self::$name(operator) => Display::fmt(operator, f),)+
                    Self::Fallback(operator) => write!(f, "Fallback({operator})"),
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
        pub struct $name(pub SmallVec<[Number; INLINE_COLOR_COMPONENTS]>);

        impl Display for $name {
            fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
                fmt_operator(f, stringify!($name), self.0.iter().map(|n| n as &dyn Display))
            }
        }
    };
    ($name:ident<$b:lifetime, $a:lifetime>(..Number, Option<Name>)) => {
        #[derive(Debug, PartialEq, Clone)]
        pub struct $name<$b, $a>(
            pub SmallVec<[Number; INLINE_COLOR_COMPONENTS]>,
            pub Option<&$b Name<$a>>,
        );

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

fn read_named_color<'b, 'a>(
    operands: &'b [Object<'a>],
) -> Option<(
    SmallVec<[Number; INLINE_COLOR_COMPONENTS]>,
    Option<&'b Name<'a>>,
)> {
    let mut numbers = smallvec![];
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
    use crate::content::TypedIter;
    use crate::content::ops::{
        BeginMarkedContentWithProperties, ClosePath, EndMarkedContent, FillPathNonZero, LineTo,
        MarkedContentPointWithProperties, MoveTo, NonStrokeColorDeviceRgb, NonStrokeColorNamed,
        SetGraphicsState, ShowText, StrokeColorNamed, Transform, TypedInstruction,
    };
    use crate::object::Name;
    use crate::object::Number;
    use crate::object::Object;
    use crate::object::{Dict, FromBytes};
    fn n(num: i32) -> Number {
        Number::from_i32(num)
    }

    #[test]
    fn basic_ops_1() {
        let input = b"
1 0 0 -1 0 200 cm
/g0 gs
1 0 0 rg
";

        let mut iter = TypedIter::new(input);

        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::Transform(Transform(a, b, c, d, e, f)))
                if [a, b, c, d, e, f] == [n(1), n(0), n(0), n(-1), n(0), n(200)]
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::SetGraphicsState(SetGraphicsState(name)))
                if name.as_ref() == b"g0"
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::NonStrokeColorDeviceRgb(NonStrokeColorDeviceRgb(r, g, b)))
                if [r, g, b] == [n(1), n(0), n(0)]
        ));
        assert!(iter.next().is_none());
    }

    #[test]
    fn basic_ops_2() {
        let input = b"
20 20 m
180 20 l
180 180 l
20 180 l
h
f
";

        let mut iter = TypedIter::new(input);

        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::MoveTo(MoveTo(x, y))) if [x, y] == [n(20), n(20)]
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::LineTo(LineTo(x, y))) if [x, y] == [n(180), n(20)]
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::LineTo(LineTo(x, y))) if [x, y] == [n(180), n(180)]
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::LineTo(LineTo(x, y))) if [x, y] == [n(20), n(180)]
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::ClosePath(ClosePath))
        ));
        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::FillPathNonZero(FillPathNonZero))
        ));
        assert!(iter.next().is_none());
    }

    #[test]
    fn display_ops() {
        let mut iter = TypedIter::new(
            b"h 2 w 1 0 0 RG 0 0 10 20 re 10 20 m 30 20 60 40 90 80 c \
              0.1 0.2 SC 0.0 scn 1.0 /Spot SCN (Hello) Tj <00FF> Tj foo",
        );

        assert_eq!(format!("{}", iter.next().unwrap()), "ClosePath");
        assert_eq!(format!("{}", iter.next().unwrap()), "LineWidth(2)");
        assert_eq!(
            format!("{}", iter.next().unwrap()),
            "StrokeColorDeviceRgb(1 0 0)"
        );
        assert_eq!(format!("{}", iter.next().unwrap()), "RectPath(0 0 10 20)");
        assert_eq!(format!("{}", iter.next().unwrap()), "MoveTo(10 20)");
        assert_eq!(
            format!("{}", iter.next().unwrap()),
            "CubicTo(30 20 60 40 90 80)"
        );
        assert_eq!(format!("{}", iter.next().unwrap()), "StrokeColor(0.1 0.2)");
        assert_eq!(
            format!("{}", iter.next().unwrap()),
            "NonStrokeColorNamed(0.0)"
        );
        assert_eq!(
            format!("{}", iter.next().unwrap()),
            "StrokeColorNamed(1.0 /Spot)"
        );
        assert_eq!(format!("{}", iter.next().unwrap()), "ShowText(\"Hello\")");
        assert_eq!(format!("{}", iter.next().unwrap()), "ShowText([0, 255])");
        assert_eq!(format!("{}", iter.next().unwrap()), "Fallback(foo)");
        assert!(iter.next().is_none());
    }

    #[test]
    fn scn() {
        let input = b"
0.0 scn
1.0 1.0 1.0 /DeviceRgb SCN
";

        let mut iter = TypedIter::new(input);

        match iter.next() {
            Some(TypedInstruction::NonStrokeColorNamed(NonStrokeColorNamed(nums, None))) => {
                assert_eq!(nums.as_slice(), &[Number::from_f32(0.0)]);
            }
            other => panic!("unexpected instruction: {other:?}"),
        }

        match iter.next() {
            Some(TypedInstruction::StrokeColorNamed(StrokeColorNamed(nums, Some(name)))) => {
                assert_eq!(
                    nums.as_slice(),
                    &[
                        Number::from_f32(1.0),
                        Number::from_f32(1.0),
                        Number::from_f32(1.0)
                    ]
                );
                assert_eq!(name.as_ref(), b"DeviceRgb");
            }
            other => panic!("unexpected instruction: {other:?}"),
        }

        assert!(iter.next().is_none());
    }

    #[test]
    fn scn_device_n_pattern() {
        let input = [b"0.5 ".repeat(32), b"/P0 scn 0 0 m".to_vec()].concat();

        let mut iter = TypedIter::new(&input);

        match iter.next() {
            Some(TypedInstruction::NonStrokeColorNamed(NonStrokeColorNamed(nums, Some(name)))) => {
                assert_eq!(nums.as_slice(), &[Number::from_f32(0.5); 32]);
                assert_eq!(name.as_ref(), b"P0");
            }
            other => panic!("unexpected instruction: {other:?}"),
        }

        assert!(matches!(iter.next(), Some(TypedInstruction::MoveTo(_))));
        assert!(iter.next().is_none());
    }

    #[test]
    fn dp() {
        let input = b"/Attribute<</ShowCenterPoint false >> DP";

        let mut iter = TypedIter::new(input);

        match iter.next() {
            Some(TypedInstruction::MarkedContentPointWithProperties(
                MarkedContentPointWithProperties(name, object),
            )) => {
                assert_eq!(name.as_ref(), b"Attribute");
                assert_eq!(
                    object,
                    &Object::Dict(Dict::from_bytes(b"<</ShowCenterPoint false >>").unwrap())
                );
            }
            other => panic!("unexpected instruction: {other:?}"),
        }

        assert!(iter.next().is_none());
    }

    #[test]
    fn bdc_with_dict() {
        let input = b"/Span << /MCID 0 /Alt (Alt)>> BDC EMC";

        let mut iter = TypedIter::new(input);

        match iter.next() {
            Some(TypedInstruction::BeginMarkedContentWithProperties(
                BeginMarkedContentWithProperties(name, object),
            )) => {
                assert_eq!(name.as_ref(), b"Span");
                assert_eq!(
                    object,
                    &Object::Dict(Dict::from_bytes(b"<< /MCID 0 /Alt (Alt)>>").unwrap())
                );
            }
            other => panic!("unexpected instruction: {other:?}"),
        }

        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::EndMarkedContent(EndMarkedContent))
        ));
        assert!(iter.next().is_none());
    }

    #[test]
    fn bdc_with_name() {
        let input = b"/Span /Name BDC EMC";

        let mut iter = TypedIter::new(input);

        match iter.next() {
            Some(TypedInstruction::BeginMarkedContentWithProperties(
                BeginMarkedContentWithProperties(name, object),
            )) => {
                assert_eq!(name.as_ref(), b"Span");
                assert_eq!(object, &Object::Name(Name::new_unescaped(b"Name")));
            }
            other => panic!("unexpected instruction: {other:?}"),
        }

        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::EndMarkedContent(EndMarkedContent))
        ));
        assert!(iter.next().is_none());
    }

    #[test]
    fn stray_delimiters_between_instructions() {
        let mut iter = TypedIter::new(b"(First) Tj (Second) ] Tj ) } { > (Third) Tj");

        let mut texts = vec![];
        while let Some(instruction) = iter.next() {
            match instruction {
                TypedInstruction::ShowText(ShowText(text)) => texts.push(text.as_bytes().to_vec()),
                other => panic!("unexpected instruction: {other:?}"),
            }
        }

        assert_eq!(
            texts,
            [b"First".to_vec(), b"Second".to_vec(), b"Third".to_vec()]
        );
    }

    #[test]
    fn inline_image_without_ei() {
        let mut iter =
            TypedIter::new(b"0 0 1 rg BI /W 2 /H 2 /BPC 8 /CS /G /F /AHx ID 0066CCFF > 0 1 0 rg");

        assert!(matches!(
            iter.next(),
            Some(TypedInstruction::NonStrokeColorDeviceRgb(_))
        ));
        assert!(iter.next().is_none());
    }

    fn parse(content: &[u8]) {
        let mut iter = TypedIter::new(content);

        while iter.next().is_some() {}
    }

    #[test]
    fn many_inline_images_without_end_marker() {
        let content = b"BI /W 1 /H 1 /BPC 8 /CS /G /F /A85 ID ab EI\n".repeat(20_000);

        parse(&content);
    }

    #[test]
    fn many_inline_images_without_valid_end() {
        let content = b"BI /W 1 /H 1 /BPC 8 /CS /G /F /Fl ID \x80 EI \x81\n".repeat(20_000);

        parse(&content);
    }

    #[test]
    fn inline_images_followed_by_comments() {
        let content = b"q BI /W 1 /H 1 /BPC 8 /CS /G ID \x29 EI Q % RECEIVED\n".repeat(40);

        parse(&content);
    }
}
