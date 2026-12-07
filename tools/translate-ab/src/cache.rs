//! A revision's full pass, kept on disk so a later run against the same revision skips it.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::listing::{Counts, Key, Listing, Output, Times};

/// What one full `translate-native --list` pass of a revision gave.
#[derive(Debug, PartialEq)]
pub struct Pass {
    pub wall_us: u64,
    pub listing: Listing,
}

/// First line of a stored pass; changes with the stored text's layout and with what the passes'
/// lines mean, so an older entry is a miss.
const FORMAT: &str = "translate-ab pass 2";

/// Free text on one field: no tabs or line breaks.
fn flat(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

pub fn encode(pass: &Pass) -> String {
    let l = &pass.listing;
    let mut out = format!("{FORMAT}\nwall\t{}\n", pass.wall_us);
    if let Some(c) = l.counts {
        let _ = writeln!(out, "counts\t{}\t{}", c.translated, c.programs);
    }
    for (k, t) in &l.times {
        let _ = writeln!(out, "time\t{k}\t{}\t{}", t.translate_us, t.pipeline_us);
    }
    for (k, o) in &l.outputs {
        let _ = writeln!(out, "dxil\t{k}\t{}\t{:016x}", o.size, o.digest);
    }
    for (k, c) in &l.containers {
        let _ = writeln!(out, "container\t{k}\t{c}");
    }
    for (k, n) in &l.names {
        let _ = writeln!(out, "name\t{k}\t{}", flat(n));
    }
    for (k, r) in &l.reasons {
        let _ = writeln!(out, "reason\t{k}\t{}", flat(r));
    }
    for (k, c) in &l.codes {
        let _ = writeln!(out, "code\t{k}\t{c}");
    }
    for (k, r) in &l.rules {
        let _ = writeln!(out, "rules\t{k}\t{r}");
    }
    out
}

pub fn decode(text: &str) -> Result<Pass, String> {
    let mut lines = text.lines();
    if lines.next() != Some(FORMAT) {
        return Err("not a pass in this format".to_owned());
    }
    let mut wall_us = None;
    let mut l = Listing::default();
    let num = |s: &str| s.parse::<u64>().map_err(|_| format!("{s:?} is no number"));
    let strings = |m: &mut BTreeMap<Key, String>, f: &[&str]| match f {
        [k, v] => {
            m.insert((*k).to_owned(), (*v).to_owned());
            Ok(())
        }
        _ => Err("a field is missing".to_owned()),
    };
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        let (kind, f) = (f[0], &f[1..]);
        match (kind, f) {
            ("wall", [w]) => wall_us = Some(num(w)?),
            ("counts", [t, p]) => {
                l.counts = Some(Counts {
                    translated: num(t)?,
                    programs: num(p)?,
                })
            }
            ("time", [k, t, p]) => {
                l.times.insert(
                    (*k).to_owned(),
                    Times {
                        translate_us: num(t)?,
                        pipeline_us: num(p)?,
                    },
                );
            }
            ("dxil", [k, size, digest]) => {
                let digest = u64::from_str_radix(digest, 16)
                    .map_err(|_| format!("{digest:?} is no digest"))?;
                l.outputs.insert(
                    (*k).to_owned(),
                    Output {
                        size: num(size)?,
                        digest,
                    },
                );
            }
            ("container", f) => strings(&mut l.containers, f)?,
            ("name", f) => strings(&mut l.names, f)?,
            ("reason", f) => strings(&mut l.reasons, f)?,
            ("code", f) => strings(&mut l.codes, f)?,
            ("rules", f) => strings(&mut l.rules, f)?,
            _ => return Err(format!("unknown line {line:?}")),
        }
    }
    Ok(Pass {
        wall_us: wall_us.ok_or("no wall time")?,
        listing: l,
    })
}

/// A shader file a pass read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputFile {
    pub path: String,
    /// BLAKE3 of its bytes, in hex: a file rewritten with other bytes of the same length within
    /// the second its time is kept to is another input.
    pub digest: String,
}

/// Everything a pass depends on besides the revision's code.
#[derive(Debug, Clone, Default)]
pub struct KeyParts {
    /// What the revision translates by (`key::translation_key`), not its commit: revisions
    /// that translate the same share a pass.
    pub translation: String,
    pub host: String,
    /// The `LARP_*` variables (and `RUSTFLAGS`) larp and its build see, as the run sets them.
    pub env: Vec<(String, String)>,
    pub inputs: Vec<InputFile>,
    pub jobs: Option<usize>,
    /// `key::engine_digest`: the `translate-native` source that made the pass (its lines are
    /// its) and what it was built from (`key::build_key`).
    pub engine: String,
}

/// The text an entry is stored under: every field that can change what a pass lists, one per
/// line. Kept beside the entry, and compared whole, so a hash clash cannot serve a wrong one.
pub fn key_text(k: &KeyParts) -> String {
    let mut env = k.env.clone();
    env.sort();
    let mut inputs = k.inputs.clone();
    inputs.sort_by(|a, b| a.path.cmp(&b.path));
    let mut out = format!("{FORMAT}\ntranslation {}\nhost {}\n", k.translation, k.host);
    let _ = writeln!(
        out,
        "engine {} jobs {}",
        k.engine,
        k.jobs.map_or("default".to_owned(), |j| j.to_string()),
    );
    for (n, v) in env {
        let _ = writeln!(out, "env {n}={v}");
    }
    for f in inputs {
        let _ = writeln!(out, "file {} {}", f.path, f.digest);
    }
    out
}

/// FNV-1a, 64 bits.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The folder name of an entry: a digest of the key text.
pub fn entry_name(key_text: &str) -> String {
    format!("{:016x}", fnv1a(key_text.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass() -> Pass {
        let mut l = Listing {
            counts: Some(Counts {
                translated: 2,
                programs: 3,
            }),
            ..Listing::default()
        };
        for (k, t, p, size, digest) in [("~a Cs", 10, 1, 100, 0xabc), ("~b Ps", 20, 0, 5, 7)] {
            l.times.insert(
                k.into(),
                Times {
                    translate_us: t,
                    pipeline_us: p,
                },
            );
            l.outputs.insert(k.into(), Output { size, digest });
            l.containers.insert(k.into(), format!("c{t}"));
            l.names.insert(k.into(), format!("name of {k}"));
        }
        l.reasons.insert("~c Vs".into(), "emit: a\tb\nc".into());
        l.codes
            .insert("~a Cs".into(), "2880:bb0a7864d4805479".into());
        l.rules.insert("~a Cs".into(), "none".into());
        l.rules.insert("~b Ps".into(), "5a5a5a5a5a5a5a5a".into());
        l.names.insert("~c Vs".into(), "failing".into());
        Pass {
            wall_us: 12_345_678,
            listing: l,
        }
    }

    /// Passes kept before the `code` and `rules` lines lack them: a miss, not a pass without
    /// keys.
    #[test]
    fn a_pass_of_the_format_before_code_keys_is_a_miss() {
        let old = "translate-ab pass 1\nwall\t5\ncounts\t1\t1\n";
        assert!(decode(old).is_err());
        // Positive control: the same lines in this format read.
        let now = old.replacen("translate-ab pass 1", FORMAT, 1);
        assert_eq!(decode(&now).map(|p| p.wall_us), Ok(5));
    }

    #[test]
    fn a_pass_survives_the_disk() {
        let p = pass();
        let back = decode(&encode(&p)).unwrap();
        // Tabs and line breaks inside a reason are flattened; everything else is as it was.
        let mut want = pass();
        want.listing
            .reasons
            .insert("~c Vs".into(), "emit: a b c".into());
        assert_eq!(back, want);
        assert_eq!(back.listing.outputs["~a Cs"].digest, 0xabc);
    }

    #[test]
    fn a_pass_from_another_format_or_cut_short_is_refused() {
        assert!(decode("something else\nwall\t1\n").is_err());
        assert!(decode("").is_err());
        // No wall line: a write that stopped early.
        assert!(decode(&format!("{FORMAT}\n")).is_err());
        assert!(decode(&format!("{FORMAT}\nwall\t1\ntime\tk\tx\t1\n")).is_err());
        assert!(decode(&format!("{FORMAT}\nwall\t1\nbogus\tk\n")).is_err());
        assert!(decode(&format!("{FORMAT}\nwall\t1\n")).is_ok());
    }

    fn parts() -> KeyParts {
        KeyParts {
            translation: "0123456789abcdef".into(),
            host: "nvidia".into(),
            env: vec![("LARP_X".into(), "1".into()), ("LARP_A".into(), "2".into())],
            inputs: vec![
                InputFile {
                    path: "/b".into(),
                    digest: "02".into(),
                },
                InputFile {
                    path: "/a".into(),
                    digest: "01".into(),
                },
            ],
            jobs: None,
            engine: "0123".into(),
        }
    }

    #[test]
    fn the_key_ignores_the_order_variables_and_files_were_given_in() {
        let mut other = parts();
        other.env.reverse();
        other.inputs.reverse();
        assert_eq!(key_text(&parts()), key_text(&other));
    }

    #[test]
    fn every_field_of_the_key_matters() {
        let mut seen = vec![key_text(&parts())];
        type Change = Box<dyn Fn(&mut KeyParts)>;
        let variants: Vec<Change> = vec![
            Box::new(|k| k.translation = "fedcba9876543210".into()),
            Box::new(|k| k.host = "amd".into()),
            Box::new(|k| k.env.push(("LARP_NEW".into(), "1".into()))),
            Box::new(|k| k.env[0].1 = "other".into()),
            Box::new(|k| k.inputs[0].digest = "03".into()),
            Box::new(|k| k.inputs[0].path = "/c".into()),
            Box::new(|k| drop(k.inputs.pop())),
            Box::new(|k| k.jobs = Some(4)),
            Box::new(|k| k.engine = "4567".into()),
        ];
        for v in variants {
            let mut k = parts();
            v(&mut k);
            let t = key_text(&k);
            assert!(!seen.contains(&t), "{t}");
            seen.push(t);
        }
    }

    #[test]
    fn entries_are_named_by_the_key_digest() {
        let t = key_text(&parts());
        let name = entry_name(&t);
        assert_eq!(name.len(), 16);
        assert_eq!(name, entry_name(&key_text(&parts())));
        assert_ne!(name, entry_name(&format!("{t}x")));
        // FNV-1a reference values.
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
