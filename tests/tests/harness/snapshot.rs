use crate::harness::args::args;
use crate::harness::references;
use crate::harness::report::{self, Page};
use crate::harness::runner::Outcome;
use crate::harness::ui::count;
use image::buffer::ConvertBuffer;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbImage, Rgba, RgbaImage};
use std::fmt::Write;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Suite {
    Raster,
    Svg,
    Write,
}

impl Suite {
    fn dir(self) -> &'static str {
        match self {
            Self::Raster => "raster",
            Self::Svg => "svg",
            Self::Write => "write",
        }
    }
}

pub(crate) fn check(
    suite: Suite,
    kind: &str,
    stem: &str,
    pages: Vec<RgbaImage>,
    max_diff_pixels: u32,
) -> (Outcome, Vec<Page>) {
    const PIXEL_THRESHOLD: u8 = 3;

    if pages.is_empty() {
        return (Outcome::Failed("document has no pages".into()), vec![]);
    }

    let ci = args().ci.is_some();
    let tolerance = if ci { 0 } else { PIXEL_THRESHOLD };
    let relative = format!("{}/{kind}", suite.dir());

    let mut new = 0;
    let mut changed = 0;
    let mut failures = vec![];
    let mut report_pages = vec![];

    for (index, actual) in pages.iter().enumerate() {
        let base = if pages.len() == 1 {
            format!("{relative}/{stem}")
        } else {
            format!("{relative}/{stem}_p{index}")
        };
        let key = format!("{base}.png");
        let page_index = (pages.len() > 1).then_some(index);

        let hash = references::hash(actual);
        references::record(&key, &hash, actual);

        let Some(expected) = references::expected(&key) else {
            report_pages.push(Page::Missing {
                index: page_index,
                actual: report::save(&key, &encode_png(actual)),
                size: actual.dimensions(),
            });
            if ci {
                new += 1;
            } else {
                failures.push((
                    index,
                    format!("missing reference image (rendered hash {hash})"),
                ));
            }
            continue;
        };

        if hash == expected {
            continue;
        }

        let (reference, reference_path) = match references::load(expected) {
            Ok(reference) => reference,
            Err(err) => {
                failures.push((
                    index,
                    format!(
                        "rendered hash {hash} differs from expected {expected}, and the reference image {err}"
                    ),
                ));
                continue;
            }
        };
        let diff = get_diff(&reference, actual, tolerance);

        if !ci && diff.exceeding <= max_diff_pixels {
            continue;
        }

        let actual_href = report::save(&key, &encode_png(actual));
        let reference_href = report::copy(&format!("{base}.ref.png"), &reference_path);
        let diff_href = report::save(&format!("{base}.diff.png"), &diff.mask_png());

        report_pages.push(Page::Changed {
            index: page_index,
            reference: reference_href,
            actual: actual_href,
            diff: diff_href,
            pixels: diff.pixels,
            max_delta: diff.max_delta,
            reference_size: reference.dimensions(),
            actual_size: actual.dimensions(),
        });

        if ci {
            changed += 1;
        } else {
            failures.push((
                index,
                format!(
                    "{} pixels differ by more than {tolerance} (max deviation {}, rendered hash {hash}, expected {expected})",
                    count(diff.exceeding as usize),
                    diff.max_delta
                ),
            ));
        }
    }

    let outcome = match failures.as_slice() {
        [] if changed > 0 => Outcome::Changed(changed),
        [] if new > 0 => Outcome::New(new),
        [] => Outcome::Passed,
        [(index, failure)] if pages.len() > 1 => {
            Outcome::Failed(format!("page {index}: {failure}"))
        }
        [(_, failure)] => Outcome::Failed(failure.clone()),
        failures => {
            let mut message = format!("{} pages failed", failures.len());
            for (index, failure) in failures {
                write!(message, "\npage {index}: {failure}").unwrap();
            }
            Outcome::Failed(message)
        }
    };

    (outcome, report_pages)
}

pub(crate) fn encode_png(image: &RgbaImage) -> Vec<u8> {
    let mut png = vec![];
    let encoder =
        PngEncoder::new_with_quality(&mut png, CompressionType::Default, FilterType::Adaptive);
    let (width, height) = image.dimensions();
    if image.pixels().all(|pixel| pixel.0[3] == 255) {
        let rgb: RgbImage = image.convert();
        encoder.write_image(&rgb, width, height, ExtendedColorType::Rgb8)
    } else {
        encoder.write_image(image, width, height, ExtendedColorType::Rgba8)
    }
    .unwrap();

    png
}

fn get_diff(expected: &RgbaImage, actual: &RgbaImage, tolerance: u8) -> Diff {
    let width = expected.width().max(actual.width());
    let height = expected.height().max(actual.height());

    let mut mask = RgbaImage::new(width, height);
    let mut pixels = 0;
    let mut exceeding = 0;
    let mut max_delta = 0;

    for y in 0..height {
        for x in 0..width {
            let delta = match (
                expected.get_pixel_checked(x, y),
                actual.get_pixel_checked(x, y),
            ) {
                (Some(expected), Some(actual)) => deviation(expected, actual),
                _ => 255,
            };

            if delta == 0 {
                continue;
            }

            pixels += 1;
            if delta > tolerance {
                exceeding += 1;
            }
            max_delta = max_delta.max(delta);
            let color = match delta {
                1..=2 => [201, 164, 0, 255],
                3..=20 => [224, 123, 0, 255],
                _ => [217, 48, 37, 255],
            };
            mask.put_pixel(x, y, Rgba(color));
        }
    }

    add_halo(&mut mask);

    Diff {
        pixels,
        exceeding,
        max_delta,
        mask,
    }
}

struct Diff {
    pixels: u32,
    exceeding: u32,
    max_delta: u8,
    mask: RgbaImage,
}

impl Diff {
    fn mask_png(&self) -> Vec<u8> {
        let mut png = vec![];
        let (width, height) = self.mask.dimensions();
        PngEncoder::new(&mut png)
            .write_image(&self.mask, width, height, ExtendedColorType::Rgba8)
            .unwrap();

        png
    }
}

fn deviation(pixel1: &Rgba<u8>, pixel2: &Rgba<u8>) -> u8 {
    pixel1
        .0
        .iter()
        .zip(pixel2.0.iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

// Keeps single differing pixels visible when the report scales a page down.
fn add_halo(mask: &mut RgbaImage) {
    const RADIUS: i64 = 3;

    let exact = mask.clone();
    let (width, height) = (i64::from(mask.width()), i64::from(mask.height()));
    for (x, y, pixel) in exact.enumerate_pixels() {
        if pixel.0[3] != 255 {
            continue;
        }
        for dy in -RADIUS..=RADIUS {
            for dx in -RADIUS..=RADIUS {
                let (nx, ny) = (i64::from(x) + dx, i64::from(y) + dy);
                if nx < 0 || ny < 0 || nx >= width || ny >= height {
                    continue;
                }
                let target = mask.get_pixel_mut(nx as u32, ny as u32);
                if target.0[3] == 0 {
                    *target = Rgba([pixel.0[0], pixel.0[1], pixel.0[2], 90]);
                }
            }
        }
    }
}
