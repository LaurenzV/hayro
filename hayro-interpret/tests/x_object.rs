use crate::{record, trace};
use hayro_interpret::{InterpreterSettings, InterpreterWarning};
use hayro_test_support::PdfBuilder;
use std::sync::{Arc, Mutex};

#[test]
fn unbalanced_state_operators() {
    let pdf = PdfBuilder::with_content("/X Do 0 0 m 1 1 l S", "/XObject << /X 5 0 R >>").stream(
        5,
        "/Subtype /Form /BBox [0 0 5 5] /Group << /S /Transparency >>",
        "Q Q 1 0 0 RG q 0 0 2 2 re W n",
    );

    assert_eq!(
        trace(pdf.build()),
        [
            "group",
            "clip M0,0 L5,0 L5,5 L0,5 Z",
            "clip M0,0 L2,0 L2,2 L0,2 Z",
            "pop clip",
            "pop clip",
            "pop group",
            "path #000000 M0,0 L1,1",
        ]
    );
}

#[test]
fn form_that_draws_itself() {
    let pdf = PdfBuilder::with_content("/X Do", "/XObject << /X 5 0 R >>").stream(
        5,
        "/Subtype /Form /BBox [0 0 5 5] /Resources << /XObject << /X 5 0 R >> >>",
        "/X Do /X Do",
    );

    trace(pdf.build());
}

#[test]
fn form_fan_out_operation_limit() {
    let settings = InterpreterSettings {
        max_operations: Some(100_000),
        ..InterpreterSettings::default()
    };

    assert!(matches!(
        fan_out_warnings(settings)[..],
        [InterpreterWarning::OperationLimitExceeded]
    ));
}

#[test]
fn form_fan_out_cancelled() {
    let settings = InterpreterSettings {
        cancel: Some(Arc::new(|| true)),
        ..InterpreterSettings::default()
    };

    assert!(matches!(
        fan_out_warnings(settings)[..],
        [InterpreterWarning::Cancelled]
    ));
}

// Twelve nested forms that each draw the next one ten times.
fn fan_out_warnings(settings: InterpreterSettings) -> Vec<InterpreterWarning> {
    let mut pdf = PdfBuilder::with_content("/X Do", "/XObject << /X 5 0 R >>");

    for number in 5..17 {
        pdf = pdf.stream(
            number,
            &format!(
                "/Subtype /Form /BBox [0 0 5 5] /Resources << /XObject << /X {} 0 R >> >>",
                number + 1
            ),
            "/X Do ".repeat(10),
        );
    }

    let warnings = Arc::new(Mutex::new(Vec::new()));
    let sink = warnings.clone();
    let settings = InterpreterSettings {
        warning_sink: Arc::new(move |warning| sink.lock().unwrap().push(warning)),
        ..settings
    };

    record(pdf.build(), settings);

    warnings.lock().unwrap().clone()
}
