use crate::trace_content;
use hayro_test_support::check_peak_memory;

#[test]
fn segments_without_move_to() {
    trace_content("7 4 l 1 1 2 2 3 3 c 1 1 2 2 v h S", "");
}

#[test]
fn many_unbalanced_saves() {
    let content = "q ".repeat(200_000);

    check_peak_memory(10_000_000, || {
        trace_content(content, "");
    });
}
