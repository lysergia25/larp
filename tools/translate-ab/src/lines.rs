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

#[cfg(test)]
mod tests {
    use super::*;

    const LABEL: &str = "shaders.bin@0x10 a:b #00112233aabbccdd ~deadbeefdeadbeef Cs";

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
    }
}
