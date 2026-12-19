use crate::WORKSPACE_PATH;
use crate::fonts::{fallback_fonts, interpreter_settings};
use crate::harness::args::args;
use crate::harness::manifest::entries;
use crate::harness::report::Page;
use crate::harness::runner::{Outcome, Test};
use crate::harness::snapshot::{Suite, check, encode_png};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::vello_cpu::Pixels;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use hayro_svg::SvgRenderSettings;
use hayro_syntax::Pdf;
use image::buffer::ConvertBuffer;
use image::{RgbImage, RgbaImage};
use resvg::tiny_skia::{Color, Pixmap, PixmapPaint};
use resvg::usvg::{Options, Resolvers, Transform, Tree};
use std::ops::RangeInclusive;

pub(crate) fn tests() -> (Vec<Test>, Vec<String>) {
    let mut tests = vec![];
    let mut ignored = vec![];

    for entry in entries() {
        let name = format!("raster::{}", entry.name);
        if entry.ignore {
            ignored.push(name);
            continue;
        }

        tests.push(snapshot_test(
            name,
            &entry.file,
            &entry.password,
            move |pdf| {
                let settings = RenderSettings {
                    aliasing_threshold: entry.aliasing_threshold,
                    ..Default::default()
                };
                let pages = render_pdf(pdf, &entry.name, &settings, entry.range.clone());
                check(
                    Suite::Raster,
                    entry.kind,
                    &entry.stem,
                    pages,
                    entry.max_diff_pixels,
                )
            },
        ));

        if entry.svg {
            let name = format!("svg::{}", entry.name);
            tests.push(snapshot_test(
                name,
                &entry.file,
                &entry.password,
                move |pdf| {
                    let pages = render_svg(pdf, &entry.name, entry.range.clone());
                    check(
                        Suite::Svg,
                        entry.kind,
                        &entry.stem,
                        pages,
                        entry.max_diff_pixels,
                    )
                },
            ));
        }
    }

    (tests, ignored)
}

pub(crate) fn snapshot_test(
    name: String,
    file: &'static str,
    password: &'static str,
    test: impl Fn(&Pdf) -> (Outcome, Vec<Page>) + Send + Sync + 'static,
) -> Test {
    let files = std::iter::once(file.to_string())
        .chain(fallback_fonts())
        .collect();

    Test::with_report(name, files, move || match try_load_pdf(file, password) {
        Ok(pdf) => test(&pdf),
        Err(err) => (Outcome::Failed(err), vec![]),
    })
}

pub(crate) fn render_pdf(
    pdf: &Pdf,
    name: &str,
    render_settings: &RenderSettings,
    range: Option<RangeInclusive<usize>>,
) -> Vec<RgbaImage> {
    render_pages(pdf, &interpreter_settings(), render_settings, range)
        .into_iter()
        .enumerate()
        .map(|(idx, pixmap)| {
            let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
            let page = match pixmap.try_take_rgb8(ImageAlphaType::Alpha) {
                Pixels::Rgb8(data) => RgbImage::from_raw(width, height, data).unwrap().convert(),
                Pixels::Rgba8(data) => RgbaImage::from_raw(width, height, data).unwrap(),
            };

            if args().store {
                let dir = WORKSPACE_PATH.join("store/pdf");
                let _ = std::fs::create_dir_all(&dir);

                std::fs::write(dir.join(format!("{name}_{idx}.png")), encode_png(&page)).unwrap();
            }

            page
        })
        .collect()
}

pub(crate) fn render_pages(
    pdf: &Pdf,
    settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    range: Option<RangeInclusive<usize>>,
) -> Vec<hayro::vello_cpu::Pixmap> {
    let cache = RenderCache::new();
    let pixmap_settings = PixmapSettings {
        bg_color: WHITE,
        ..Default::default()
    };

    pdf.pages()
        .iter()
        .enumerate()
        .filter(|(idx, _)| range.as_ref().is_none_or(|range| range.contains(idx)))
        .map(|(_, page)| hayro::render(page, &cache, settings, render_settings, &pixmap_settings))
        .collect()
}

pub(crate) fn load_pdf(path: &str) -> Pdf {
    try_load_pdf(path, "").unwrap()
}

pub(crate) fn read(path: &str) -> Vec<u8> {
    std::fs::read(WORKSPACE_PATH.join(path)).unwrap()
}

fn render_svg(pdf: &Pdf, name: &str, range: Option<RangeInclusive<usize>>) -> Vec<RgbaImage> {
    let cache = hayro_svg::RenderCache::new();
    let interpreter_settings = interpreter_settings();
    let render_settings = SvgRenderSettings::default();

    pdf.pages()
        .iter()
        .enumerate()
        .filter(|(idx, _)| range.as_ref().is_none_or(|range| range.contains(idx)))
        .map(|(idx, page)| {
            let svg = hayro_svg::convert(page, &cache, &interpreter_settings, &render_settings);

            if args().store {
                let dir = WORKSPACE_PATH.join("store/svg");
                let _ = std::fs::create_dir_all(&dir);

                std::fs::write(dir.join(format!("{name}_{idx}.svg")), svg.as_bytes()).unwrap();
            }

            let tree = Tree::from_data(svg.as_bytes(), &Options::default(), &Resolvers::default())
                .unwrap();
            let mut rendered = Pixmap::new(
                tree.size().width().ceil() as u32,
                tree.size().height().ceil() as u32,
            )
            .unwrap();
            resvg::render(&tree, Transform::default(), &mut rendered.as_mut());

            // A workaround for https://github.com/linebender/resvg/issues/1069
            let mut composited = Pixmap::new(rendered.width(), rendered.height()).unwrap();
            composited.fill(Color::from_rgba8(255, 255, 255, 255));
            composited.draw_pixmap(
                0,
                0,
                rendered.as_ref(),
                &PixmapPaint::default(),
                Transform::default(),
                None,
            );

            let (width, height) = (composited.width(), composited.height());
            RgbaImage::from_raw(width, height, composited.take()).unwrap()
        })
        .collect()
}

fn try_load_pdf(path: &str, password: &str) -> Result<Pdf, String> {
    let content = std::fs::read(WORKSPACE_PATH.join(path))
        .map_err(|err| format!("couldn't read {path}: {err}"))?;
    Pdf::new_with_password(content, password)
        .map_err(|err| format!("couldn't load {path}: {err:?}"))
}
