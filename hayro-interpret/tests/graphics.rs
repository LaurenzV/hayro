use crate::trace_content;

#[test]
fn segments_without_move_to() {
    trace_content("7 4 l 1 1 2 2 3 3 c 1 1 2 2 v h S", "");
}
