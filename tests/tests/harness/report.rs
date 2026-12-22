use crate::WORKSPACE_PATH;
use crate::harness::args::args;
use crate::harness::runner::{Outcome, TestResult};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) enum Page {
    Changed {
        index: Option<usize>,
        reference: String,
        actual: String,
        diff: String,
        pixels: u32,
        max_delta: u8,
        reference_size: (u32, u32),
        actual_size: (u32, u32),
    },
    Missing {
        index: Option<usize>,
        actual: String,
        size: (u32, u32),
    },
}

impl Page {
    fn to_json(&self) -> Value {
        match self {
            Self::Changed {
                index,
                reference,
                actual,
                diff,
                pixels,
                max_delta,
                reference_size,
                actual_size,
            } => json!({
                "page": index,
                "missing": false,
                "reference": reference,
                "actual": actual,
                "diff": diff,
                "pixels": pixels,
                "max_delta": max_delta,
                "reference_size": [reference_size.0, reference_size.1],
                "actual_size": [actual_size.0, actual_size.1],
            }),
            Self::Missing {
                index,
                actual,
                size,
            } => json!({
                "page": index,
                "missing": true,
                "actual": actual,
                "actual_size": [size.0, size.1],
            }),
        }
    }
}

pub(crate) fn clear() {
    let _ = std::fs::remove_file(html_path());
    let _ = std::fs::remove_dir_all(files_dir());
}

pub(crate) fn save(relative: &str, data: &[u8]) -> String {
    let path = files_dir().join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
    href(relative)
}

pub(crate) fn copy(relative: &str, from: &Path) -> String {
    let path = files_dir().join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::copy(from, path).unwrap();
    href(relative)
}

pub(crate) fn write(results: &[TestResult]) -> Option<PathBuf> {
    let mut reported: Vec<_> = results
        .iter()
        .filter_map(|result| match &result.outcome {
            Outcome::Failed(message) => Some((result, Some(message))),
            _ if !result.pages.is_empty() => Some((result, None)),
            _ => None,
        })
        .collect();
    if reported.is_empty() {
        return None;
    }
    reported.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));

    let failed = reported
        .iter()
        .filter(|(_, message)| message.is_some())
        .count();
    let tests: Vec<Value> = reported
        .iter()
        .map(|(result, message)| {
            json!({
                "name": result.name,
                "message": message,
                "pages": result.pages.iter().map(Page::to_json).collect::<Vec<_>>(),
            })
        })
        .collect();

    let data = json!({
        "total": results.len(),
        "failed": failed,
        "ci": args().ci.is_some(),
        "tests": tests,
    });
    // Keeps the data from closing the surrounding script element.
    let data = data.to_string().replace("</", "<\\/");

    let path = html_path();
    std::fs::write(&path, TEMPLATE.replace("__REPORT_DATA__", &data)).ok()?;
    Some(path)
}

const TEMPLATE: &str = include_str!("report.html");

fn files_dir() -> PathBuf {
    WORKSPACE_PATH.join("report")
}

fn html_path() -> PathBuf {
    WORKSPACE_PATH.join("report.html")
}

fn href(relative: &str) -> String {
    format!("report/{relative}")
}
