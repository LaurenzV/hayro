use hayro::hayro_interpret::InterpreterSettings;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};
use pdfium_render::prelude::*;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

#[derive(Clone, Copy, PartialEq)]
enum BackendKind {
    Pdfium,
    Hayro,
}

enum Backend {
    Pdfium(Pdfium),
    Hayro,
}

struct Cli {
    input_dir: PathBuf,
    backends: Vec<BackendKind>,
    save_bitmaps: bool,
    iterations: usize,
}

struct Column {
    backend: Backend,
    save_root: Option<PathBuf>,
    summary: BackendSummary,
}

struct PageBitmap {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[derive(Default)]
struct BackendSummary {
    success_count: usize,
    failure_count: usize,
    total_pages: usize,
    total_bytes: usize,
    total_duration: Duration,
}

enum BackendCell {
    Success(Duration),
    Failure(String),
}

const ANSI_GREEN: &str = "\x1b[32m";
const ANSI_RED: &str = "\x1b[31m";
const ANSI_RESET: &str = "\x1b[0m";
const ALL_BACKENDS: [BackendKind; 2] = [BackendKind::Pdfium, BackendKind::Hayro];
const FAILURE_TEXT: &str = "failed to open PDF";
const TIME_EXAMPLE: &str = "12345.678 ms";
const DELTA_HEADER: &str = "hayro vs pdfium";
const DELTA_EXAMPLE: &str = "+123.45% slower";

impl BackendKind {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "pdfium" => Ok(Self::Pdfium),
            "hayro" => Ok(Self::Hayro),
            other => Err(format!("unsupported backend: {other}")),
        }
    }

    fn create(self) -> Result<Backend, String> {
        Ok(match self {
            Self::Pdfium => {
                let bindings = Pdfium::bind_to_system_library()
                    .map_err(|err| format!("failed to bind to Pdfium: {err}"))?;
                Backend::Pdfium(Pdfium::new(bindings))
            }
            Self::Hayro => Backend::Hayro,
        })
    }
}

impl Backend {
    fn name(&self) -> &'static str {
        match self {
            Self::Pdfium(_) => "pdfium",
            Self::Hayro => "hayro",
        }
    }

    fn render(&self, data: &Arc<Vec<u8>>, keep_pixels: bool) -> Result<Vec<PageBitmap>, String> {
        match self {
            Self::Pdfium(pdfium) => {
                let render_config = PdfRenderConfig::new();
                let document = pdfium
                    .load_pdf_from_byte_slice(data.as_slice(), None)
                    .map_err(|err| format!("load failed: {err}"))?;

                document
                    .pages()
                    .iter()
                    .enumerate()
                    .map(|(page_index, page)| {
                        let bitmap = page.render_with_config(&render_config).map_err(|err| {
                            format!("render failed on page {}: {err}", page_index + 1)
                        })?;

                        Ok(PageBitmap {
                            width: bitmap.width() as u32,
                            height: bitmap.height() as u32,
                            rgba: if keep_pixels {
                                bitmap.as_rgba_bytes()
                            } else {
                                Vec::new()
                            },
                        })
                    })
                    .collect()
            }
            Self::Hayro => {
                let interpreter_settings = InterpreterSettings::default();
                let render_settings = hayro::RenderSettings::default();
                let pixmap_settings = hayro::PixmapSettings {
                    bg_color: WHITE,
                    ..Default::default()
                };
                let document = hayro::hayro_syntax::Pdf::new(Arc::clone(data))
                    .map_err(|err| format!("load failed: {err:?}"))?;
                let cache = hayro::RenderCache::new();

                Ok(document
                    .pages()
                    .iter()
                    .map(|page| {
                        let pixmap = hayro::render(
                            page,
                            &cache,
                            &interpreter_settings,
                            &render_settings,
                            &pixmap_settings,
                        );

                        PageBitmap {
                            width: pixmap.width() as u32,
                            height: pixmap.height() as u32,
                            rgba: if keep_pixels {
                                pixmap.take_rgba8(ImageAlphaType::Alpha)
                            } else {
                                Vec::new()
                            },
                        }
                    })
                    .collect())
            }
        }
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse()?;
    let input_dir = cli.input_dir.canonicalize().map_err(|err| {
        format!(
            "failed to access input directory {}: {err}",
            cli.input_dir.display()
        )
    })?;

    if !input_dir.is_dir() {
        return Err(format!(
            "input path is not a directory: {}",
            input_dir.display()
        ));
    }

    let backends = cli
        .backends
        .iter()
        .map(|kind| kind.create())
        .collect::<Result<Vec<_>, _>>()?;
    let pdfs = collect_pdf_files(&input_dir);
    if pdfs.is_empty() {
        return Err(format!("no PDF files found in {}", input_dir.display()));
    }

    let mut columns = Vec::with_capacity(backends.len());
    for backend in backends {
        let save_root = if cli.save_bitmaps {
            let path = derive_save_root(&input_dir, backend.name());
            fs::create_dir_all(&path)
                .map_err(|err| format!("failed to create output root {}: {err}", path.display()))?;
            Some(path)
        } else {
            None
        };
        columns.push(Column {
            backend,
            save_root,
            summary: BackendSummary::default(),
        });
    }

    let name_width = pdfs
        .iter()
        .map(|pdf_path| {
            display_path(&input_dir, pdf_path)
                .display()
                .to_string()
                .len()
        })
        .fold("pdf".len(), usize::max);
    let delta_width = (cli.backends.contains(&BackendKind::Pdfium)
        && cli.backends.contains(&BackendKind::Hayro))
    .then(|| DELTA_HEADER.len().max(DELTA_EXAMPLE.len()));

    let names = columns
        .iter()
        .map(|column| column.backend.name())
        .collect::<Vec<_>>();
    println!(
        "backends={} pdfs={} input={}",
        names.join(","),
        pdfs.len(),
        input_dir.display()
    );
    println!("iterations={}", cli.iterations);
    for column in &columns {
        if let Some(path) = &column.save_root {
            println!(
                "saving_bitmaps_{}={}",
                column.backend.name(),
                path.display()
            );
        }
    }
    print_table_header(&columns, name_width, delta_width);

    for (pdf_index, pdf_path) in pdfs.iter().enumerate() {
        let relative = display_path(&input_dir, pdf_path);
        let pdf_bytes = match fs::read(pdf_path) {
            Ok(bytes) => Arc::new(bytes),
            Err(err) => {
                let error = format!("failed to open PDF ({err})");
                for column in &mut columns {
                    column.summary.failure_count += 1;
                }
                let cells = columns
                    .iter()
                    .map(|_| BackendCell::Failure(error.clone()))
                    .collect();
                print_table_row(&columns, name_width, delta_width, relative, cells);
                continue;
            }
        };

        let mut cells = columns
            .iter()
            .map(|_| BackendCell::Failure(String::from("-")))
            .collect::<Vec<_>>();
        let mut order = (0..columns.len()).collect::<Vec<_>>();
        if pdf_index % 2 == 1 {
            order.reverse();
        }

        for index in order {
            let column = &mut columns[index];
            match bench(
                &column.backend,
                &pdf_bytes,
                cli.iterations,
                column.save_root.is_some(),
            ) {
                Ok((duration, pages)) => {
                    if let Some(save_root) = &column.save_root {
                        save_png_bitmaps(save_root, &input_dir, pdf_path, &pages)?;
                    }
                    let summary = &mut column.summary;
                    summary.success_count += 1;
                    summary.total_pages += pages.len();
                    summary.total_bytes += pages
                        .iter()
                        .map(|page| page.width as usize * page.height as usize * 4)
                        .sum::<usize>();
                    summary.total_duration += duration;
                    cells[index] = BackendCell::Success(duration);
                }
                Err(err) => {
                    column.summary.failure_count += 1;
                    cells[index] = BackendCell::Failure(err);
                }
            }
        }

        print_table_row(&columns, name_width, delta_width, relative, cells);
    }

    println!();
    print_summary_table(&columns);

    Ok(())
}

fn bench(
    backend: &Backend,
    data: &Arc<Vec<u8>>,
    iterations: usize,
    keep_pixels: bool,
) -> Result<(Duration, Vec<PageBitmap>), String> {
    let start = Instant::now();
    let pages = backend.render(data, false)?;
    for _ in 1..iterations {
        backend.render(data, false)?;
    }
    let duration = start.elapsed() / iterations as u32;

    let pages = if keep_pixels {
        backend.render(data, true)?
    } else {
        pages
    };

    Ok((duration, pages))
}

impl Cli {
    fn parse() -> Result<Self, String> {
        let mut args = env::args_os();
        let program = args
            .next()
            .unwrap_or_else(|| OsString::from("render_bench"));

        let mut input_dir = None;
        let mut backends = ALL_BACKENDS.to_vec();
        let mut save_bitmaps = false;
        let mut iterations = 1;

        while let Some(arg) = args.next() {
            match arg.to_string_lossy().as_ref() {
                "--backend" => {
                    let value = args
                        .next()
                        .ok_or_else(|| String::from("--backend requires a value"))?;
                    backends = parse_backend_list(&value.to_string_lossy())?;
                }
                "--save-bitmaps" => {
                    save_bitmaps = true;
                }
                "--iter" => {
                    let value = args
                        .next()
                        .ok_or_else(|| String::from("--iter requires a value"))?;
                    iterations = parse_iteration_count(&value.to_string_lossy())?;
                }
                "--help" | "-h" => {
                    print_help(&program);
                    std::process::exit(0);
                }
                _ if arg.to_string_lossy().starts_with('-') => {
                    return Err(format!("unknown flag: {}", arg.to_string_lossy()));
                }
                _ => {
                    if input_dir.is_some() {
                        return Err(String::from("only one input directory may be provided"));
                    }
                    input_dir = Some(PathBuf::from(arg));
                }
            }
        }

        Ok(Self {
            input_dir: input_dir.ok_or_else(|| String::from("missing input directory"))?,
            backends,
            save_bitmaps,
            iterations,
        })
    }
}

fn print_help(program: &OsString) {
    println!(
        "Usage: {} <input-dir> [--backend <name>] [--iter <count>] [--save-bitmaps]",
        Path::new(program).display()
    );
    println!();
    println!("Options:");
    println!(
        "  --backend <name>     Backend to use: pdfium, hayro, comma-separated list, or all. Default: pdfium,hayro"
    );
    println!(
        "  --iter <count>       Run each benchmark this many times and report the average. Default: 1"
    );
    println!("  --save-bitmaps       Save page bitmaps as PNG files into <input-dir>-<backend>");
}

fn parse_backend_list(value: &str) -> Result<Vec<BackendKind>, String> {
    if value == "all" {
        return Ok(ALL_BACKENDS.to_vec());
    }

    let mut backends = Vec::new();
    for backend in value.split(',') {
        let backend = backend.trim();
        if backend.is_empty() {
            return Err(String::from("backend list contains an empty entry"));
        }
        let backend = BackendKind::parse(backend)?;
        if !backends.contains(&backend) {
            backends.push(backend);
        }
    }

    if backends.is_empty() {
        return Err(String::from("backend list may not be empty"));
    }

    Ok(backends)
}

fn parse_iteration_count(value: &str) -> Result<usize, String> {
    let iterations = value
        .parse::<usize>()
        .map_err(|_| format!("invalid iteration count: {value}"))?;

    if iterations == 0 {
        return Err(String::from("--iter must be greater than zero"));
    }
    if iterations > u32::MAX as usize {
        return Err(format!("--iter must be at most {}", u32::MAX));
    }

    Ok(iterations)
}

fn column_width(column: &Column) -> usize {
    column
        .backend
        .name()
        .len()
        .max(FAILURE_TEXT.len())
        .max(TIME_EXAMPLE.len())
}

fn print_table_header(columns: &[Column], name_width: usize, delta_width: Option<usize>) {
    print!("{:<name_width$}", "pdf");
    for column in columns {
        print!(
            "  {:>width$}",
            column.backend.name(),
            width = column_width(column)
        );
    }
    if let Some(width) = delta_width {
        print!("  {DELTA_HEADER:>width$}");
    }
    println!();
}

fn print_table_row(
    columns: &[Column],
    name_width: usize,
    delta_width: Option<usize>,
    pdf_name: &Path,
    cells: Vec<BackendCell>,
) {
    let mut all_success = true;
    let mut rendered_columns = Vec::with_capacity(cells.len());
    let mut pdfium_duration = None;
    let mut hayro_duration = None;

    for (column, cell) in columns.iter().zip(cells) {
        match cell {
            BackendCell::Success(duration) => {
                match column.backend {
                    Backend::Pdfium(_) => pdfium_duration = Some(duration),
                    Backend::Hayro => hayro_duration = Some(duration),
                }
                rendered_columns.push(format!("{:.3} ms", duration.as_secs_f64() * 1000.0));
            }
            BackendCell::Failure(error) => {
                all_success = false;
                rendered_columns.push(error);
            }
        }
    }

    let color = if all_success { ANSI_GREEN } else { ANSI_RED };
    let pdf_name = pdf_name.display().to_string();

    print!("{color}{pdf_name:<name_width$}");
    for (rendered, column) in rendered_columns.iter().zip(columns) {
        print!("  {:>width$}", rendered, width = column_width(column));
    }
    if let Some(width) = delta_width {
        let delta = match (pdfium_duration, hayro_duration) {
            (Some(pdfium), Some(hayro)) => format_hayro_delta(pdfium, hayro),
            _ => String::from("-"),
        };
        print!("  {delta:>width$}");
    }
    println!("{ANSI_RESET}");
}

fn format_hayro_delta(pdfium: Duration, hayro: Duration) -> String {
    let pdfium_ms = pdfium.as_secs_f64() * 1000.0;
    if pdfium_ms == 0.0 {
        return String::from("-");
    }

    let hayro_ms = hayro.as_secs_f64() * 1000.0;
    let percent = ((hayro_ms - pdfium_ms) / pdfium_ms) * 100.0;

    if percent.abs() < 0.005 {
        return String::from("0.00%");
    }
    if percent > 0.0 {
        format!("+{percent:.2}% slower")
    } else {
        format!("{:.2}% faster", -percent)
    }
}

fn print_summary_table(columns: &[Column]) {
    let backend_width = columns
        .iter()
        .map(|column| column.backend.name().len())
        .fold("backend".len(), usize::max);

    println!(
        "{:<backend_width$}  {:>4}  {:>4}  {:>5}  {:>10}  {:>10}",
        "backend", "ok", "err", "pages", "bytes", "total_ms",
    );

    for column in columns {
        let summary = &column.summary;
        println!(
            "{:<backend_width$}  {:>4}  {:>4}  {:>5}  {:>10}  {:>10.3}",
            column.backend.name(),
            summary.success_count,
            summary.failure_count,
            summary.total_pages,
            summary.total_bytes,
            summary.total_duration.as_secs_f64() * 1000.0,
        );
    }
}

fn collect_pdf_files(input_dir: &Path) -> Vec<PathBuf> {
    let mut files = WalkDir::new(input_dir)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        })
        .map(|entry| entry.into_path())
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn derive_save_root(input_dir: &Path, backend_name: &str) -> PathBuf {
    let base_name = input_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("bitmaps");

    let suffixed = format!("{base_name}-{backend_name}");

    match input_dir.parent() {
        Some(parent) => parent.join(suffixed),
        None => PathBuf::from(suffixed),
    }
}

fn save_png_bitmaps(
    save_root: &Path,
    input_root: &Path,
    pdf_path: &Path,
    bitmaps: &[PageBitmap],
) -> Result<(), String> {
    let output_dir = save_root.join(display_path(input_root, pdf_path).with_extension(""));
    fs::create_dir_all(&output_dir).map_err(|err| {
        format!(
            "failed to create output directory {}: {err}",
            output_dir.display()
        )
    })?;

    for (page_index, bitmap) in bitmaps.iter().enumerate() {
        let file_path = output_dir.join(format!(
            "page_{:04}_{}x{}.png",
            page_index + 1,
            bitmap.width,
            bitmap.height
        ));
        let file = File::create(&file_path)
            .map_err(|err| format!("failed to create bitmap {}: {err}", file_path.display()))?;
        PngEncoder::new(file)
            .write_image(
                &bitmap.rgba,
                bitmap.width,
                bitmap.height,
                ColorType::Rgba8.into(),
            )
            .map_err(|err| format!("failed to write bitmap {}: {err}", file_path.display()))?;
    }

    Ok(())
}

fn display_path<'a>(input_root: &'a Path, pdf_path: &'a Path) -> &'a Path {
    pdf_path.strip_prefix(input_root).unwrap_or(pdf_path)
}
