//! What `translate-native --list` prints, as data.

use std::collections::BTreeMap;

/// A program's name for comparing runs: the hash of its container, of its code, and its stage
/// (`#<container> ~<code> <stage>` in the line's label; `Ps.0`, `Ps.1` where the code has
/// several programs of one stage). Containers that share their code are told apart: rules keyed
/// by the container can make them emit differently.
pub type Key = String;

/// A program's times in one run, in microseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Times {
    pub translate_us: u64,
    pub pipeline_us: u64,
}

/// One emitted shader: its size and a digest of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    pub size: u64,
    pub digest: u64,
}

/// The `programs` summary line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub translated: u64,
    pub programs: u64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    /// From the time lines (absent in a larp that does not print them).
    pub times: BTreeMap<Key, Times>,
    /// What each emitted program emitted, from the `dxil` lines.
    pub outputs: BTreeMap<Key, Output>,
    /// The container each program was translated from (`#<hash>` in its label): what
    /// `translate-native --only` takes.
    pub containers: BTreeMap<Key, String>,
    /// A readable name for each program seen in the lines.
    pub names: BTreeMap<Key, String>,
    /// Why a program stopped, from the first line that says so.
    pub reasons: BTreeMap<Key, String>,
    /// The key of each program's GFX10 code, `<bytes>:<FNV-1a hex>`, from the `code` lines.
    pub codes: BTreeMap<Key, String>,
    /// The rules by hash on each program's container, 16 hex digits or `none`, from the
    /// `rules` lines.
    pub rules: BTreeMap<Key, String>,
    /// `None` when larp printed no summary (it stopped early).
    pub counts: Option<Counts>,
}

/// A line's program: the label from its container's `#<hash>` on (`#<hash> ~<code> <stage>`, or
/// `#<hash>` alone for a program that never got as far as a code hash).
pub fn program_key(label: &str) -> Key {
    let tokens: Vec<&str> = label.split_whitespace().collect();
    let start = tokens.iter().rposition(|t| t.starts_with('#')).unwrap_or(0);
    tokens[start..].join(" ")
}

/// The container's hash, from the `#<hash>` in a label.
pub fn container_hash(label: &str) -> Option<String> {
    label
        .split_whitespace()
        .rev()
        .find_map(|t| t.strip_prefix('#'))
        .map(str::to_owned)
}

/// The label less its path, offset and code hash: `<record name> #<hash> <stage>`.
pub fn display_name(label: &str) -> String {
    let Some(at) = label.rfind("@0x") else {
        return label.to_owned();
    };
    let mut tokens = label[at..].split_whitespace().skip(1).peekable();
    let mut name = Vec::new();
    while let Some(t) = tokens.next_if(|t| !t.starts_with('#')) {
        name.push(t);
    }
    let Some(hash) = tokens.next() else {
        return label.to_owned();
    };
    name.push(hash);
    if let Some(stage) = tokens.filter(|t| !t.starts_with('~')).last() {
        name.push(stage);
    }
    name.join(" ")
}

/// Lines about a program that is emitted, which say nothing of why one is not.
const INFO: [&str; 9] = [
    "validated",
    "pipeline created",
    "duplicate",
    "replaced",
    "killed lanes",
    "LDS meetings",
    "moves halves",
    "adds raw view",
    "dxil ",
];

/// `<bytes> B <16 hex digits>`, after `dxil `.
fn parse_dxil(rest: &str) -> Option<Output> {
    let mut w = rest.split_whitespace();
    let (size, "B", digest) = (w.next()?, w.next()?, w.next()?) else {
        return None;
    };
    Some(Output {
        size: size.parse().ok()?,
        digest: u64::from_str_radix(digest, 16).ok()?,
    })
}

/// `<bytes> <16 hex digits>`, after `code `, as `<bytes>:<hex>`.
fn parse_code(rest: &str) -> Option<String> {
    let mut w = rest.split_whitespace();
    let (len, fnv, None) = (w.next()?.parse::<usize>().ok()?, w.next()?, w.next()) else {
        return None;
    };
    let fnv = u64::from_str_radix(fnv, 16)
        .ok()
        .filter(|_| fnv.len() == 16)?;
    Some(format!("{len}:{fnv:016x}"))
}

/// `none` or 16 hex digits, after `rules `.
fn parse_rules(rest: &str) -> Option<String> {
    let rest = rest.trim();
    let hex = rest.len() == 16 && rest.bytes().all(|b| b.is_ascii_hexdigit());
    (rest == "none" || hex).then(|| rest.to_owned())
}

pub fn parse_listing(text: &str) -> Listing {
    let mut l = Listing::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("programs ") {
            let mut w = rest.split_whitespace();
            if let (Some(t), Some("translated"), Some("of"), Some(p)) =
                (w.next(), w.next(), w.next(), w.next())
                && let (Ok(translated), Ok(programs)) = (t.parse(), p.parse())
            {
                l.counts = Some(Counts {
                    translated,
                    programs,
                });
            }
            continue;
        }
        let Some((head, rest)) = line.split_once("  ") else {
            continue;
        };
        if line.starts_with(' ') || !head.contains(" #") {
            continue;
        }
        // Failures name the offset in the program: `<label> at 0x1f  <reason>`.
        let label = match head.rsplit_once(" at 0x") {
            Some((label, off)) if !off.contains(' ') => label,
            _ => head,
        };
        let key = program_key(label);
        let rest = rest.trim();
        if let Some(t) = rest.strip_prefix("time ") {
            let mut w = t.split_whitespace();
            if let (Some(a), Some("us"), Some("pipeline"), Some(b), Some("us")) =
                (w.next(), w.next(), w.next(), w.next(), w.next())
                && let (Ok(translate_us), Ok(pipeline_us)) = (a.parse(), b.parse())
            {
                l.times.insert(
                    key.clone(),
                    Times {
                        translate_us,
                        pipeline_us,
                    },
                );
                l.names.insert(key.clone(), display_name(label));
                if let Some(c) = container_hash(label) {
                    l.containers.insert(key, c);
                }
            }
        } else if let Some(d) = rest.strip_prefix("dxil ") {
            if let Some(out) = parse_dxil(d) {
                l.outputs.insert(key, out);
            }
        } else if let Some(code) = rest.strip_prefix("code ").and_then(parse_code) {
            l.codes.insert(key, code);
        } else if let Some(rules) = rest.strip_prefix("rules ").and_then(parse_rules) {
            l.rules.insert(key, rules);
        } else if !INFO.iter().any(|p| rest.starts_with(p)) {
            l.names
                .entry(key.clone())
                .or_insert_with(|| display_name(label));
            l.reasons.entry(key).or_insert_with(|| rest.to_owned());
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_start_at_the_container_hash() {
        assert_eq!(
            program_key(
                "D:\\a b\\shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs"
            ),
            "#00112233aabbccdd ~deadbeefdeadbeef Cs"
        );
        // The path, offset and record name do not matter: the same container on another machine.
        assert_eq!(
            program_key("/x/s.rpf@0x99 other #00112233aabbccdd ~deadbeefdeadbeef Cs"),
            "#00112233aabbccdd ~deadbeefdeadbeef Cs"
        );
        // Another container with the same code is another program.
        assert_eq!(
            program_key("/x/s.rpf@0x99 other #ffffffffffffffff ~deadbeefdeadbeef Cs"),
            "#ffffffffffffffff ~deadbeefdeadbeef Cs"
        );
        // A stage that did not get as far as its code hash: the container.
        assert_eq!(
            program_key("s.rpf@0x20 a b #1111111111111111"),
            "#1111111111111111"
        );
        assert_eq!(program_key("odd"), "odd");
    }

    #[test]
    fn the_container_is_the_hash_after_the_hash_sign() {
        assert_eq!(
            container_hash("s.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs").as_deref(),
            Some("00112233aabbccdd")
        );
        assert_eq!(container_hash("no hash here"), None);
    }

    #[test]
    fn names_drop_the_path_offset_and_code_hash() {
        assert_eq!(
            display_name("shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs"),
            "water:CS #00112233aabbccdd Cs"
        );
        assert_eq!(
            display_name("D:\\a b\\shaders.rpf@0x20 #1111111111111111 ~cafebabecafebabe Ps"),
            "#1111111111111111 Ps"
        );
        // Nothing to recognise: as given.
        assert_eq!(display_name("odd label"), "odd label");
    }

    /// Lines of the shapes a listing has: the `time` and `dxil` lines `lines.rs` makes (with a
    /// nonzero pipeline time and a `validated` line, which `translate-native` does not print
    /// but the parser takes), a failure, and a tally line, which is no program.
    const LISTING: &str = "\
containers   3 (0 duplicates skipped)
programs     1 translated of 2 (10 IR instructions)
shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs  time 1234 us pipeline 56 us
shaders.rpf@0x20 #1111111111111111 ~cafebabecafebabe Ps  time 7 us pipeline 0 us
shaders.rpf@0x20 #1111111111111111 ~cafebabecafebabe Ps at 0x1f  emit: a lane mask read as data
shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs  validated
shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs  dxil 3 B 6437b3ac38465133
       1  emit: a lane mask read as data  (e.g. shaders.rpf@0x20 ...)
";

    const WATER: &str = "#00112233aabbccdd ~deadbeefdeadbeef Cs";
    const PS: &str = "#1111111111111111 ~cafebabecafebabe Ps";

    #[test]
    fn parses_the_time_line_larp_prints() {
        let l = parse_listing(LISTING);
        assert_eq!(l.times.len(), 2);
        assert_eq!(
            l.times[WATER],
            Times {
                translate_us: 1234,
                pipeline_us: 56
            }
        );
        assert_eq!(
            l.times[PS],
            Times {
                translate_us: 7,
                pipeline_us: 0
            }
        );
        assert_eq!(l.names[WATER], "water:CS #00112233aabbccdd Cs");
        assert_eq!(l.containers[WATER], "00112233aabbccdd");
    }

    #[test]
    fn parses_the_dxil_line_larp_prints() {
        let l = parse_listing(LISTING);
        assert_eq!(
            l.outputs[WATER],
            Output {
                size: 3,
                digest: 0x6437_b3ac_3846_5133
            }
        );
        // The program that did not emit has no output (positive control).
        assert_eq!(l.outputs.len(), 1);
    }

    #[test]
    fn a_failure_line_gives_the_reason_without_its_offset() {
        let l = parse_listing(LISTING);
        assert_eq!(l.reasons[PS], "emit: a lane mask read as data");
        // Programs with only an info line ("validated", "dxil") have no reason; the tally line is
        // no program.
        assert_eq!(l.reasons.len(), 1);
    }

    #[test]
    fn a_dxil_line_that_is_not_one_is_ignored() {
        let l = parse_listing(
            "s@0x1 n #1111111111111111 ~aaaaaaaaaaaaaaaa Cs  dxil many B zz\n\
             s@0x1 n #1111111111111111 ~aaaaaaaaaaaaaaaa Cs  dxil 5 bytes 00\n",
        );
        assert!(l.outputs.is_empty());
        assert!(l.reasons.is_empty());
    }

    #[test]
    fn the_lines_translate_native_prints_read_back() {
        use crate::lines::{dxil_line, time_line};
        let label = "/g/shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Ps.1";
        let text = format!(
            "programs     1 translated of 1 (5 IR instructions)
{}
{}
",
            time_line(label, std::time::Duration::from_micros(1234)),
            dxil_line(label, b"abc"),
        );
        let l = parse_listing(&text);
        let key = "#00112233aabbccdd ~deadbeefdeadbeef Ps.1";
        assert_eq!(
            l.times[key],
            Times {
                translate_us: 1234,
                pipeline_us: 0
            }
        );
        assert_eq!(
            l.outputs[key],
            Output {
                size: 3,
                digest: u64::from_str_radix(&blake3::hash(b"abc").to_hex()[..16], 16).unwrap()
            }
        );
        assert_eq!(l.containers[key], "00112233aabbccdd");
        assert_eq!(l.names[key], "water:CS #00112233aabbccdd Ps.1");
        assert!(l.reasons.is_empty());
    }

    #[test]
    fn code_and_rules_lines_are_keys_not_reasons() {
        use crate::lines::{code_line, rules_line};
        let label = "/g/shaders.rpf@0x10 water:CS #00112233aabbccdd ~deadbeefdeadbeef Cs";
        let other = "/g/shaders.rpf@0x20 #1111111111111111 ~cafebabecafebabe Ps";
        let text = [
            code_line(label, 2880, 0xbb0a_7864_d480_5479),
            rules_line(label, Some(&[0x5a; 32])),
            code_line(other, 16, 7),
            rules_line(other, None),
            // Not a code line: a reason that starts with the word.
            format!("{other}  code at 0x40 has no form"),
        ]
        .join("\n");
        let l = parse_listing(&text);
        let (water, ps) = (
            "#00112233aabbccdd ~deadbeefdeadbeef Cs",
            "#1111111111111111 ~cafebabecafebabe Ps",
        );
        assert_eq!(l.codes[water], "2880:bb0a7864d4805479");
        assert_eq!(l.codes[ps], "16:0000000000000007");
        assert_eq!(l.rules[water], "5a5a5a5a5a5a5a5a");
        assert_eq!(l.rules[ps], "none");
        assert_eq!(l.codes.len(), 2);
        // Only the line that is no key is a reason (positive control: it is read).
        assert_eq!(
            l.reasons.iter().collect::<Vec<_>>(),
            [(&ps.to_owned(), &"code at 0x40 has no form".to_owned())]
        );
    }

    #[test]
    fn the_summary_line_counts_programs() {
        assert_eq!(
            parse_listing(LISTING).counts,
            Some(Counts {
                translated: 1,
                programs: 2
            })
        );
        // Larp that stopped before the summary.
        assert_eq!(parse_listing("a  time 1 us pipeline 0 us\n").counts, None);
    }
}
