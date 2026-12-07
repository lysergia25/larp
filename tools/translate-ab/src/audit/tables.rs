//! The data files of the rules by hash as text: their entries, and the same files with entries
//! deleted. Every table file (`emit/by_hash/*.rs`, `emit/sites/table.rs`) is one `&[...]` of
//! entries, `include!`d where the table is declared; `by_hash/code.rs` is a block with constants
//! before its list. An entry is everything between two commas of that list (a hex literal, a
//! tuple, a struct), so deleting one is cutting its text and its comma: what the comments around
//! it say is left as it was. The one table that is not a file, `UINT_BUFFER`, is a `matches!`
//! pattern in `by_hash.rs` (`uint_buffer_without`).

use std::ops::Range;

/// One entry of a table file's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// From its first character to the comma after it (to its end when no comma follows).
    pub span: Range<usize>,
    /// Its text without comments, without the comma.
    pub code: String,
    /// The comment after it on its line, else the last block of comment lines before it in the
    /// list; `//` and line breaks removed.
    pub comment: String,
}

/// What each byte of a file is part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Code,
    Comment,
    /// Inside a string literal (its quotes are code).
    Str,
}

/// A comment: where it is, and whether it is the first thing on its line.
struct Comment {
    span: Range<usize>,
    own_line: bool,
}

/// The kind of every byte, and the comments.
fn lex(file: &str) -> Result<(Vec<Kind>, Vec<Comment>), String> {
    let b = file.as_bytes();
    let mut kinds = vec![Kind::Code; b.len()];
    let mut comments = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = file[i..].find('\n').map_or(b.len(), |n| i + n);
                let line_start = file[..i].rfind('\n').map_or(0, |n| n + 1);
                comments.push(Comment {
                    span: i..end,
                    own_line: file[line_start..i].trim().is_empty(),
                });
                kinds[i..end].fill(Kind::Comment);
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let end = file[i + 2..]
                    .find("*/")
                    .map(|n| i + 2 + n + 2)
                    .ok_or("a block comment does not end")?;
                kinds[i..end].fill(Kind::Comment);
                i = end;
            }
            b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                if j >= b.len() {
                    return Err("a string does not end".to_owned());
                }
                kinds[i + 1..j].fill(Kind::Str);
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    Ok((kinds, comments))
}

/// A comment's text: without its slashes, one line.
fn comment_text(file: &str, c: &Comment) -> String {
    let t = file[c.span.clone()].trim_start_matches('/');
    let t = t.strip_prefix(['!', '*']).unwrap_or(t);
    t.trim().to_owned()
}

/// The entries of a table file's list: the last `[...]` in its code.
pub fn entries(file: &str) -> Result<Vec<Entry>, String> {
    let (kinds, comments) = lex(file)?;
    let b = file.as_bytes();
    let code = |i: usize| kinds[i] == Kind::Code;
    let close = (0..b.len())
        .rev()
        .find(|&i| code(i) && b[i] == b']')
        .ok_or("no list in the file")?;
    let mut depth = 0usize;
    let mut open = None;
    for i in (0..close).rev().filter(|&i| code(i)) {
        match b[i] {
            b']' => depth += 1,
            b'[' if depth == 0 => {
                open = Some(i);
                break;
            }
            b'[' => depth -= 1,
            _ => {}
        }
    }
    let open = open.ok_or("the list's `]` has no `[`")?;
    // Blocks of comment lines inside the list, each as one text.
    let mut blocks: Vec<(usize, String)> = Vec::new();
    let mut last_end = None;
    for c in comments
        .iter()
        .filter(|c| c.own_line && c.span.start > open && c.span.end < close)
    {
        let text = comment_text(file, c);
        let joined = last_end.is_some_and(|e: usize| file[e..c.span.start].trim().is_empty());
        match blocks.last_mut() {
            Some((end, t)) if joined => {
                *end = c.span.end;
                if !text.is_empty() {
                    t.push(' ');
                    t.push_str(&text);
                }
            }
            _ => blocks.push((c.span.end, text)),
        }
        last_end = Some(c.span.end);
    }
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut seg = open + 1;
    for i in open + 1..=close {
        let at_end = i == close;
        if !at_end && code(i) {
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        if !(at_end || (code(i) && depth == 0 && b[i] == b',')) {
            continue;
        }
        let solid = |j: &usize| kinds[*j] != Kind::Comment && !b[*j].is_ascii_whitespace();
        if let Some(start) = (seg..i).find(solid) {
            let end = (seg..i).rev().find(solid).map_or(i, |j| j + 1);
            let span_end = if at_end { end } else { i + 1 };
            let text: String = (start..end)
                .filter(|&j| kinds[j] != Kind::Comment)
                .map(|j| b[j] as char)
                .collect();
            let line_end = file[span_end..]
                .find('\n')
                .map_or(b.len(), |n| span_end + n);
            let trailing = comments
                .iter()
                .find(|c| c.span.start >= span_end && c.span.start < line_end);
            let comment = match trailing {
                Some(c) => comment_text(file, c),
                None => blocks
                    .iter()
                    .rev()
                    .find(|(e, _)| *e <= start)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_default(),
            };
            out.push(Entry {
                span: start..span_end,
                code: text.trim().to_owned(),
                comment,
            });
        }
        seg = i + 1;
    }
    if depth != 0 {
        return Err("the list's brackets do not balance".to_owned());
    }
    Ok(out)
}

/// The file without the entries at `spans` (each an `Entry::span` of this text).
pub fn without(file: &str, spans: &[Range<usize>]) -> String {
    let mut spans = spans.to_vec();
    spans.sort_by_key(|s| s.start);
    let mut out = String::with_capacity(file.len());
    let mut at = 0;
    for s in spans {
        out.push_str(&file[at..s.start.max(at)]);
        at = at.max(s.end);
    }
    out.push_str(&file[at..]);
    out
}

/// The hex literals in `code` (`0x0a5d_4f90_47b3_dce4`), as 16 lowercase hex digits.
pub fn hex_literals(code: &str) -> Vec<String> {
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        let starts = b[i] == b'0'
            && b[i + 1] == b'x'
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'));
        if !starts {
            i += 1;
            continue;
        }
        let digits: String = code[i + 2..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
            .collect();
        i += 2 + digits.len();
        let hex: String = digits.chars().filter(|c| *c != '_').collect();
        if !hex.is_empty() {
            out.push(format!("{:0>16}", hex.to_lowercase()));
        }
    }
    out
}

/// The value of `field: <value>` in a struct's text (`len: 2880` gives `2880`).
pub fn field<'a>(code: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(n) = code[from..].find(name) {
        let at = from + n;
        from = at + name.len();
        let before = code[..at].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let rest = code[from..].trim_start();
        let Some(value) = rest.strip_prefix(':').filter(|v| !v.starts_with(':')) else {
            continue;
        };
        let end = value.find([',', '}', '\n']).unwrap_or(value.len());
        return Some(value[..end].trim());
    }
    None
}

const UINT_BUFFER: &str = "uint_buffer: matches!(h,";

/// Where `matches!(h, ...)` of `uint_buffer` is, and the pattern's literals as written.
fn uint_pattern(by_hash_rs: &str) -> Result<(Range<usize>, Vec<&str>), String> {
    let at = by_hash_rs
        .find(UINT_BUFFER)
        .ok_or("by_hash.rs has no `uint_buffer: matches!(h,`")?;
    let start = at + "uint_buffer: ".len();
    let inner = at + UINT_BUFFER.len();
    let close = by_hash_rs[inner..]
        .find(')')
        .map(|n| inner + n)
        .ok_or("`uint_buffer`'s pattern does not end")?;
    let literals = by_hash_rs[inner..close].split('|').map(str::trim).collect();
    Ok((start..close + 1, literals))
}

/// The program hashes of `UINT_BUFFER`, the `matches!` pattern of `uint_buffer` in `by_hash.rs`.
pub fn uint_buffer(by_hash_rs: &str) -> Result<Vec<String>, String> {
    let (_, literals) = uint_pattern(by_hash_rs)?;
    literals
        .iter()
        .map(|l| match hex_literals(l).as_slice() {
            [one] => Ok(one.clone()),
            _ => Err(format!("`uint_buffer`'s pattern has {l:?}, not one hash")),
        })
        .collect()
}

/// `by_hash.rs` with the given hashes left out of `UINT_BUFFER` (`false` when none is left).
pub fn uint_buffer_without(by_hash_rs: &str, gone: &[String]) -> Result<String, String> {
    let (span, literals) = uint_pattern(by_hash_rs)?;
    let hashes = uint_buffer(by_hash_rs)?;
    if let Some(g) = gone.iter().find(|g| !hashes.contains(g)) {
        return Err(format!("UINT_BUFFER has no {g}"));
    }
    let kept: Vec<&str> = literals
        .iter()
        .zip(&hashes)
        .filter(|(_, h)| !gone.contains(h))
        .map(|(l, _)| *l)
        .collect();
    let pattern = if kept.is_empty() {
        "false".to_owned()
    } else {
        format!("matches!(h, {})", kept.join(" | "))
    };
    Ok(format!(
        "{}{pattern}{}",
        &by_hash_rs[..span.start],
        &by_hash_rs[span.end..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "\
// The entries of `by_hash::ALIKE`: data only.
&[
    // First program (a [bracket] in a comment, and a comma, here).
    0x0a5d_4f90_47b3_dce4,
    // Second and third:
    // both shade.
    0xa53a_7977_fe76_2268,
    0xbe14_e72d_8636_2031,
]
";

    #[test]
    fn a_list_has_one_entry_per_literal_with_its_comment() {
        let e = entries(LIST).unwrap();
        let codes: Vec<&str> = e.iter().map(|e| e.code.as_str()).collect();
        assert_eq!(
            codes,
            [
                "0x0a5d_4f90_47b3_dce4",
                "0xa53a_7977_fe76_2268",
                "0xbe14_e72d_8636_2031"
            ]
        );
        let comments: Vec<&str> = e.iter().map(|e| e.comment.as_str()).collect();
        assert_eq!(
            comments,
            [
                "First program (a [bracket] in a comment, and a comma, here).",
                "Second and third: both shade.",
                "Second and third: both shade.",
            ]
        );
        assert_eq!(&LIST[e[1].span.clone()], "0xa53a_7977_fe76_2268,");
    }

    #[test]
    fn deleting_an_entry_cuts_its_text_and_comma_only() {
        let e = entries(LIST).unwrap();
        let got = without(LIST, &[e[1].span.clone()]);
        assert_eq!(got, LIST.replace("    0xa53a_7977_fe76_2268,\n", "    \n"));
        // What is left reads back with the other two (the edit is a list still).
        let left: Vec<String> = entries(&got).unwrap().into_iter().map(|e| e.code).collect();
        assert_eq!(left, ["0x0a5d_4f90_47b3_dce4", "0xbe14_e72d_8636_2031"]);
        // All of them: an empty list.
        let all: Vec<_> = e.iter().map(|e| e.span.clone()).collect();
        assert!(entries(&without(LIST, &all)).unwrap().is_empty());
    }

    const TRAILING: &str = "\
&[
    // A block about both.
    0xe75ab410050ae3e0, // CSVegetationPtFxOBBGpuSpawn (without skips; 4 branches left out)
    0x5c6224a6bc3a4066 // CS_AlphaTransmission (no comma after the last)
]
";

    #[test]
    fn a_comment_on_the_entrys_line_names_it() {
        let e = entries(TRAILING).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(
            e[0].comment,
            "CSVegetationPtFxOBBGpuSpawn (without skips; 4 branches left out)"
        );
        assert_eq!(
            e[1].comment,
            "CS_AlphaTransmission (no comma after the last)"
        );
        assert_eq!(&TRAILING[e[1].span.clone()], "0x5c6224a6bc3a4066");
    }

    const TUPLES: &str = "\
&[
    // CS_A: swizzles.
    (
        0xcdbe_f7a4_c5a6_bfb2,
        \"2da4beb386509b77 CS_A, [odd] // name\",
        Rules {
            swizzle_exec: true,
            unread: &[],
        },
    ),
    // CS_B
    (
        0x1111_2222_3333_4444,
        \"aaaaaaaaaaaaaaaa CS_B\",
        Rules {
            swizzle_exec: false, // inside
            unread: &[Unread { join: 0x10, from: 0x8, regs: &[Reg::V(3)] }],
        },
    ),
    (0x804b342cb4b9d1e9, Rule::LanePairs),
]
";

    #[test]
    fn tuples_and_structs_are_one_entry_each() {
        let e = entries(TUPLES).unwrap();
        assert_eq!(e.len(), 3);
        assert!(e[0].code.starts_with('(') && e[0].code.ends_with(')'));
        assert!(
            e[0].code
                .contains("\"2da4beb386509b77 CS_A, [odd] // name\"")
        );
        // Comments inside an entry are not its code.
        assert!(!e[1].code.contains("inside"));
        assert_eq!(e[1].comment, "CS_B");
        assert_eq!(e[2].code, "(0x804b342cb4b9d1e9, Rule::LanePairs)");
        assert_eq!(hex_literals(&e[1].code)[0], "1111222233334444");
        assert_eq!(field(&e[1].code, "swizzle_exec"), Some("false"));
        let got = without(TUPLES, &[e[0].span.clone()]);
        let left: Vec<String> = entries(&got)
            .unwrap()
            .iter()
            .map(|e| hex_literals(&e.code)[0].clone())
            .collect();
        assert_eq!(left, ["1111222233334444", "804b342cb4b9d1e9"]);
    }

    const BLOCK: &str = "\
// The entries of `by_hash::CODE`.
{
// Words shared by entries.
const WORDS: &[u32] = &[
    0xBE81_0380, // +0x00
];
&[
    Code {
        len: 2880,
        fnv: 0xbb0a_7864_d480_5479,
        from: 0xcc,
        to: 0x5dc,
        every_host: false,
        words: WORDS,
    },
    Code {
        len: 768,
        fnv: 0x89a2_528d_b866_59d0,
        from: 0x10,
        to: 0x20,
        every_host: true,
        words: &[0xBF80_0000],
    },
]
}
";

    #[test]
    fn a_block_s_list_is_the_last_one_in_it() {
        let e = entries(BLOCK).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(field(&e[0].code, "len"), Some("2880"));
        assert_eq!(field(&e[0].code, "fnv"), Some("0xbb0a_7864_d480_5479"));
        assert_eq!(field(&e[1].code, "every_host"), Some("true"));
        assert_eq!(field(&e[1].code, "missing"), None);
        // The constant before the list is kept whole.
        let got = without(BLOCK, &[e[0].span.clone(), e[1].span.clone()]);
        assert!(got.contains("const WORDS: &[u32] = &[\n    0xBE81_0380, // +0x00\n];"));
        assert!(entries(&got).unwrap().is_empty());
    }

    #[test]
    fn hex_literals_are_16_digits() {
        assert_eq!(
            hex_literals("(0x0a5d_4f90_47b3_dce4, 0xABC) 12 0x"),
            ["0a5d4f9047b3dce4", "0000000000000abc"]
        );
    }

    #[test]
    fn a_file_without_a_list_is_an_error() {
        assert!(entries("// nothing\nconst A: u32 = 1;\n").is_err());
        assert!(entries("&[ (0x1, \n").is_err());
    }

    const BY_HASH: &str = "\
        exchanged_adds: EXCHANGED_ADDS.contains(&h),
        // The shadow and raster classifiers access packed tile flags through R32_UINT.
        uint_buffer: matches!(h, 0x9991e29feaa26e3e | 0x67353810417f6c19 | 0x4e9b58cc637d9272)
            .then_some((4, 480)),
";

    #[test]
    fn uint_buffer_is_a_pattern_in_by_hash_rs() {
        assert_eq!(
            uint_buffer(BY_HASH).unwrap(),
            ["9991e29feaa26e3e", "67353810417f6c19", "4e9b58cc637d9272"]
        );
        let one = uint_buffer_without(BY_HASH, &["67353810417f6c19".into()]).unwrap();
        assert_eq!(one, BY_HASH.replace(" | 0x67353810417f6c19", ""));
        assert_eq!(
            uint_buffer(&one).unwrap(),
            ["9991e29feaa26e3e", "4e9b58cc637d9272"]
        );
        let all: Vec<String> = uint_buffer(BY_HASH).unwrap();
        let none = uint_buffer_without(BY_HASH, &all).unwrap();
        assert!(none.contains("uint_buffer: false\n            .then_some((4, 480)),"));
        assert!(uint_buffer_without(BY_HASH, &["0000000000000001".into()]).is_err());
        assert!(uint_buffer("no pattern here").is_err());
    }
}
