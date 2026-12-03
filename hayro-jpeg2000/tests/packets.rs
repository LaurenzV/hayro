use crate::*;

#[test]
fn progression_lrcp() {
    check("packets_progression_lrcp", reference("main_rgba"));
}

#[test]
fn progression_rlcp() {
    check("packets_progression_rlcp", reference("main_rgba"));
}

#[test]
fn progression_rpcl() {
    check("packets_progression_rpcl", reference("main_rgba"));
}

#[test]
fn progression_pcrl() {
    check("packets_progression_pcrl", reference("main_rgba"));
}

#[test]
fn progression_cprl() {
    check("packets_progression_cprl", reference("main_rgba"));
}

#[test]
fn sop() {
    check("packets_sop", reference("main_r"));
}

#[test]
fn eph() {
    check("packets_eph", reference("main_r"));
}

#[test]
fn sop_eph() {
    check("packets_sop_eph", reference("main_r"));
}

#[test]
fn layers_many() {
    check("packets_layers_many", reference("main_r"));
}

#[test]
fn late_inclusion() {
    check("packets_late_inclusion", reference("main_r"));
}

#[test]
fn lblock_large() {
    check(
        "packets_lblock_large",
        reference("stress_16bit_crop_64_0_64_64"),
    );
}

#[test]
fn passes_codeword_long() {
    check(
        "packets_passes_codeword_long",
        reference("stress_16bit_crop_64_0_64_64"),
    );
}

#[test]
fn sop_missing() {
    check("packets_sop_missing", reference("main_r"));
}

#[test]
fn ppm() {
    check("packets_ppm", reference("main_rgb"));
}

#[test]
fn ppm_sop_eph() {
    check("packets_ppm_sop_eph", reference("main_rgb"));
}

#[test]
fn ppm_many_segments() {
    check("packets_ppm_many_segments", reference("main_rgb"));
}

#[test]
fn ppm_spanning_segments() {
    check("packets_ppm_spanning_segments", reference("main_r"));
}

#[test]
fn ppm_many_tiles() {
    check("packets_ppm_many_tiles", reference("main_r"));
}

#[test]
fn ppt() {
    check("packets_ppt", reference("main_rgb"));
}

#[test]
fn ppt_many_segments() {
    check("packets_ppt_many_segments", reference("main_rgb"));
}

#[test]
fn ppt_sop_eph_tiny_tiles() {
    check(
        "packets_ppt_sop_eph_tiny_tiles",
        reference("main_rgb_crop_50_40_12_12"),
    );
}

#[test]
fn poc_lrcp() {
    check("packets_poc_lrcp", reference("main_rgb"));
}

#[test]
fn poc_rlcp() {
    check("packets_poc_rlcp", reference("main_rgb"));
}

#[test]
fn poc_rpcl() {
    check("packets_poc_rpcl", reference("main_rgb"));
}

#[test]
fn poc_pcrl() {
    check("packets_poc_pcrl", reference("main_rgb"));
}

#[test]
fn poc_cprl() {
    check("packets_poc_cprl", reference("main_rgb"));
}

#[test]
fn poc_main_header() {
    check("packets_poc_main_header", reference("main_rgb"));
}

#[test]
fn poc_main_header_tile_override() {
    check(
        "packets_poc_main_header_tile_override",
        reference("main_rgb"),
    );
}

#[test]
fn poc_per_tile() {
    check("packets_poc_per_tile", reference("main_rgb"));
}

#[test]
fn poc_main_header_ranges() {
    check("packets_poc_main_header_ranges", reference("main_rgb"));
}

#[test]
fn poc_clamped_values() {
    check("packets_poc_clamped_values", reference("main_rgb"));
}

#[test]
fn poc_subsampled() {
    check(
        "packets_poc_subsampled",
        reference("main_rgb_sub_1x1_2x2_1x2"),
    );
}

#[test]
fn poc_offset() {
    check("packets_poc_offset", reference("main_rgb"));
}

#[test]
fn poc_tile_parts() {
    check("packets_poc_tile_parts", reference("main_rgb"));
}

#[test]
fn mixed_levels_lrcp() {
    check("packets_mixed_levels_lrcp", reference("main_rgb"));
}

#[test]
fn mixed_levels_rlcp() {
    check("packets_mixed_levels_rlcp", reference("main_rgb"));
}

#[test]
fn mixed_levels_rpcl() {
    check("packets_mixed_levels_rpcl", reference("main_rgb"));
}

#[test]
fn mixed_levels_pcrl() {
    check("packets_mixed_levels_pcrl", reference("main_rgb"));
}

#[test]
fn mixed_levels_cprl() {
    check("packets_mixed_levels_cprl", reference("main_rgb"));
}

#[test]
fn empty_packets() {
    check("packets_empty_packets", reference("main_rgba"));
}

#[test]
fn eph_empty_packets() {
    check("packets_eph_empty_packets", reference("main_rgba"));
}

#[test]
fn invalid_stuff_bit() {
    check(
        "packets_invalid_stuff_bit",
        reference("packets_invalid_stuff_bit"),
    );
}

#[test]
fn covered_poc_invalid_precinct() {
    check_error(
        "packets_poc_covered_invalid_precinct",
        DecodeSettings::default(),
        "a progression iterator was invalid",
    );
}

mod poc_allocations {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct Counting;

    #[derive(Clone, Copy, Default)]
    struct Allocations {
        live: isize,
        peak: isize,
        total: usize,
    }

    thread_local! {
        static MEASUREMENT: Cell<Option<Allocations>> = const { Cell::new(None) };
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null()
                && let Some(mut counts) = MEASUREMENT.get()
            {
                counts.live += layout.size() as isize;
                counts.peak = counts.peak.max(counts.live);
                counts.total += layout.size();
                MEASUREMENT.set(Some(counts));
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if let Some(mut counts) = MEASUREMENT.get() {
                counts.live -= layout.size() as isize;
                MEASUREMENT.set(Some(counts));
            }
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn measured_decode(stream: &str) -> (Vec<u8>, isize, usize) {
        let data = read_stream(stream);
        MEASUREMENT.set(Some(Allocations::default()));
        let image = Image::new(&data, &DecodeSettings::default()).unwrap();
        let mut ctx = DecoderContext::default();
        let samples = image.decode(&mut ctx).unwrap().data_u8().unwrap();
        let counts = MEASUREMENT.take().unwrap();
        (samples, counts.peak, counts.total)
    }

    #[test]
    fn repeated_changes_are_skipped() {
        let (expected, once_peak, once) = measured_decode("packets_poc_alloc_single");
        let (actual, many_peak, many) = measured_decode("packets_poc_alloc_repeated");
        assert_eq!(actual, expected);
        assert!(
            many_peak < once_peak + once_peak / 2,
            "peak grew from {once_peak} to {many_peak} bytes"
        );
        assert!(
            many < 2 * once,
            "1000 changes allocated {many} bytes in total, against {once} for one"
        );
    }

    #[test]
    fn consecutive_changes_release_the_previous_list() {
        let (expected, once, _) = measured_decode("packets_poc_alloc_covered");
        let (actual, split, _) = measured_decode("packets_poc_alloc_split");
        assert_eq!(actual, expected);
        assert_eq!(actual.len(), 4096);
        assert!(
            split < once + 4096,
            "two changes peaked at {split} bytes, against {once} for one"
        );
    }
}
