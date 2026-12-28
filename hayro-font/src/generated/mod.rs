pub(crate) mod additional_glyph_names;
pub(crate) mod mac_expert;
pub(crate) mod mac_roman;
pub(crate) mod metrics;
pub(crate) mod standard;
pub(crate) mod symbol;
pub(crate) mod tex_glyph_names;
pub(crate) mod win_ansi;
pub(crate) mod zapf_dings;

const fn code_table(entries: &[(u8, &'static str)]) -> [Option<&'static str>; 256] {
    let mut table = [None; 256];
    let mut i = 0;

    while i < entries.len() {
        let (code, name) = entries[i];
        table[code as usize] = Some(name);
        i += 1;
    }

    table
}
