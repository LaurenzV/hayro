use crate::harness::args::Args;
use crate::harness::runner::Test;
use crate::harness::ui::Ui;
use crate::harness::{args, assets, references, report, runner, ui};
use hayro_syntax::{DecryptionError, LoadPdfError};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::LazyLock;

mod fonts;
mod harness;
mod load;
mod render;
mod text;
mod write;

static WORKSPACE_PATH: LazyLock<PathBuf> =
    LazyLock::new(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));

fn main() {
    if std::env::args().any(|arg| arg == "--bench") {
        return;
    }

    let args = args::init();
    let (tests, ignored) = collect(args);

    if args.list {
        for test in &tests {
            println!("{}", test.name);
        }
        eprintln!("{} tests", ui::count(tests.len()));
        return;
    }

    if tests.is_empty() {
        eprintln!("no tests match the given filters");
        return;
    }

    report::clear();
    if let Some(dir) = &args.ci {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
    }

    let jobs = args
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));

    let mut suites = BTreeMap::new();
    for test in &tests {
        *suites.entry(test.suite().to_string()).or_default() += 1;
    }

    let mut ui = Ui::new();
    ui.header(&suites, tests.len(), jobs.min(tests.len()));

    let mut unavailable = assets::fetch(&tests, args.offline, &mut ui);
    let (blocked, runnable): (Vec<_>, Vec<_>) = tests
        .into_iter()
        .partition(|test| unavailable.contains_key(&test.name));

    ui.tests_started(runnable.len() + blocked.len());
    let mut not_run = vec![];
    for test in blocked {
        let outcome = unavailable.remove(&test.name).unwrap();
        let result = runner::TestResult {
            name: test.name,
            outcome,
            pages: vec![],
            duration: Default::default(),
        };
        ui.finished(&result);
        not_run.push(result);
    }

    let mut results = runner::run(runnable, jobs, &mut ui);
    results.append(&mut not_run);
    if let Some(dir) = &args.ci {
        references::write_lockfile(dir);
    }
    let report = report::write(&results);
    ui.summary(&results, ignored, report.as_deref());

    let failed = results
        .iter()
        .any(|result| matches!(result.outcome, runner::Outcome::Failed(_)));
    if failed {
        std::process::exit(1);
    }
}

fn collect(args: &Args) -> (Vec<Test>, usize) {
    let (snapshots, ignored) = render::tests();

    let mut tests: Vec<Test> = snapshots
        .into_iter()
        .chain(write::tests())
        .chain(load::tests())
        .chain(text::tests())
        .chain([Test::unit("visibility", visibility)])
        .filter(|test| args.matches(&test.name))
        .collect();
    tests.sort_by(|a, b| a.name.cmp(&b.name));

    let ignored = ignored.iter().filter(|name| args.matches(name)).count();

    (tests, ignored)
}

fn visibility() {
    #[expect(dead_code)]
    fn decryption(error: &LoadPdfError) {
        match error {
            LoadPdfError::Decryption(d) => match d {
                DecryptionError::PasswordProtected => {}
                DecryptionError::InvalidEncryption => {}
                DecryptionError::UnsupportedAlgorithm => {}
            },
            LoadPdfError::Invalid => {}
        }
    }
}
