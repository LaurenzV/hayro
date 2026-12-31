pub(crate) mod additional_glyph_names;
pub(crate) mod mac_expert;
pub(crate) mod mac_roman;
pub(crate) mod metrics;
pub(crate) mod microsoft_glyph_order;
pub(crate) mod standard;
pub(crate) mod symbol;
pub(crate) mod tex_glyph_names;
pub(crate) mod win_ansi;
pub(crate) mod zapf_dings;

pub(crate) fn find_by_name<T: Copy>(entries: &[(&str, T)], name: &str) -> Option<T> {
    let index = entries.binary_search_by_key(&name, |(name, _)| name).ok()?;

    Some(entries[index].1)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_sorted() {
        fn is_sorted<T>(entries: &[(&str, T)]) -> bool {
            entries.is_sorted_by(|(a, _), (b, _)| a < b)
        }

        assert!(is_sorted(metrics::LATIN));
        assert!(is_sorted(metrics::SYMBOL));
        assert!(is_sorted(metrics::ZAPF_DING_BATS));
        assert!(is_sorted(tex_glyph_names::TEX_GLYPH_NAMES));
        assert!(is_sorted(additional_glyph_names::ADDITIONAL_GLYPH_NAMES));
    }
}
