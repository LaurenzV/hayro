use crate::trace_content;

#[test]
fn device_n_without_colorants() {
    let resources = "/ColorSpace << /C [/DeviceN [] /DeviceRGB \
                     << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [1 0 0] /N 1 >>] >>";

    trace_content("/C cs 0 0 m 1 1 l f", resources);
}
