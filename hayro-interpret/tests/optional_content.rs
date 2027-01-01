use crate::text;
use hayro_test_support::PdfBuilder;

const VIEW_OFF: &str = "/View << /ViewState /OFF >>";
const VIEW_ON: &str = "/View << /ViewState /ON >>";
const PRINT_OFF: &str = "/Print << /PrintState /OFF >>";

/// Whether a group (object 5) with the given usage is shown.
fn is_shown(config: &str, usage: &str) -> bool {
    let pdf = PdfBuilder::with_content(
        "/OC /L BDC BT /F 10 Tf (x) Tj ET EMC",
        "/Properties << /L 5 0 R >> \
         /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>",
    )
    .catalog(&format!(
        "/OCProperties << /OCGs [5 0 R] /D << {config} >> >>"
    ))
    .object(
        5,
        format!("<< /Type /OCG /Name (Layer) /Usage << {usage} >> >>"),
    );

    !text(pdf.build()).is_empty()
}

fn application(event: &str, categories: &str) -> String {
    format!("<< /Event /{event} /Category [{categories}] /OCGs [5 0 R] >>")
}

#[test]
fn usage_when_viewing() {
    let view = application("View", "/View");

    assert!(!is_shown(&format!("/AS [{view}]"), VIEW_OFF));
    assert!(is_shown(&format!("/AS [{view}] /OFF [5 0 R]"), VIEW_ON));
}

#[test]
fn usage_needs_an_application_for_viewing() {
    let print = application("Print", "/View /Print");

    assert!(is_shown("", VIEW_OFF));
    assert!(is_shown(&format!("/AS [{print}]"), VIEW_OFF));
}

#[test]
fn usage_without_a_state_for_the_category() {
    let view = application("View", "/View");

    assert!(is_shown(&format!("/AS [{view}]"), PRINT_OFF));
    assert!(!is_shown(&format!("/AS [{view}] /OFF [5 0 R]"), PRINT_OFF));
}

#[test]
fn all_usages_must_be_on() {
    let usage = format!("{VIEW_ON} {PRINT_OFF}");
    let both = application("View", "/View /Print");
    let view = application("View", "/View");
    let print = application("View", "/Print");

    assert!(!is_shown(&format!("/AS [{both}]"), &usage));
    assert!(!is_shown(&format!("/AS [{print} {view}]"), &usage));
    assert!(!is_shown(&format!("/AS [{view} {print}]"), &usage));
}
