//! The per-program lines `translate-native` prints and `translate-ab` reads
//! (`listing::parse_listing`): one file, built into both programs, so they cannot drift apart.

use std::time::Duration;

/// How long a program took to translate: `<label>  time <us> us pipeline 0 us`.
pub fn time_line(label: &str, translating: Duration) -> String {
    format!("{label}  time {} us pipeline 0 us", translating.as_micros())
}

/// What a program emitted: `<label>  dxil <bytes> B <first 16 hex digits of its BLAKE3>`.
pub fn dxil_line(label: &str, dxil: &[u8]) -> String {
    format!(
        "{label}  dxil {} B {}",
        dxil.len(),
        &blake3::hash(dxil).to_hex()[..16]
    )
}

/// The key of a program's GFX10 code as stored, as `by_hash::CODE` keys its rules:
/// `<label>  code <bytes> <FNV-1a in 16 hex digits>`.
pub fn code_line(label: &str, len: usize, fnv: u64) -> String {
    format!("{label}  code {len} {fnv:016x}")
}

/// Which rules by hash apply to a program's container (`larp_shader::emit::rules_for`):
/// `<label>  rules <first 16 hex digits of the digest>`, or `rules none` when none does.
pub fn rules_line(label: &str, digest: Option<&[u8; 32]>) -> String {
    match digest {
        Some(d) => format!(
            "{label}  rules {}",
            &blake3::Hash::from_bytes(*d).to_hex()[..16]
        ),
        None => format!("{label}  rules none"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LABEL: &str = "shaders.rpf@0x10 a:b #00112233aabbccdd ~deadbeefdeadbeef Cs";

    #[test]
    fn the_lines_read_as_documented() {
        assert_eq!(
            time_line(LABEL, Duration::from_micros(1234)),
            format!("{LABEL}  time 1234 us pipeline 0 us")
        );
        assert_eq!(
            dxil_line(LABEL, b"abc"),
            format!("{LABEL}  dxil 3 B 6437b3ac38465133")
        );
        assert_eq!(
            code_line(LABEL, 2880, 0xbb0a_7864_d480_5479),
            format!("{LABEL}  code 2880 bb0a7864d4805479")
        );
        assert_eq!(
            code_line(LABEL, 4, 0x1f),
            format!("{LABEL}  code 4 000000000000001f")
        );
        let mut digest = [0u8; 32];
        digest[0] = 0xab;
        digest[7] = 0x01;
        digest[8] = 0xff;
        assert_eq!(
            rules_line(LABEL, Some(&digest)),
            format!("{LABEL}  rules ab00000000000001")
        );
        assert_eq!(rules_line(LABEL, None), format!("{LABEL}  rules none"));
    }
}
