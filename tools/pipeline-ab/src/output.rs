//! What the tool reads back: the bench's lines (`bench/pipeline_ab_bench.rs` prints them) and the
//! test executable in cargo's build messages.

/// One timed creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Creation {
    pub us: u64,
    /// The host took it (a failure is counted, and timed like the others).
    pub ok: bool,
    pub compute: bool,
    /// Static samplers over its stages.
    pub samplers: u32,
    /// What the lists know it by.
    pub key: String,
}

/// The adapter the device is on, as the driver reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// Four hex digits (`10de` NVIDIA, `1002` AMD), `0000` from Wine's own dxgi.
    pub vendor: String,
    pub device: String,
    pub name: String,
}

impl Adapter {
    pub fn describe(&self) -> String {
        format!("{} ({}:{})", self.name, self.vendor, self.device)
    }
}

/// One pass of the bench: one process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PassOutput {
    /// Records in the list, and those of the asked kind.
    pub listed: u64,
    pub matching: u64,
    pub adapter: Option<Adapter>,
    pub creations: Vec<Creation>,
    pub loaded_with_blob: u64,
    pub made_without_blob: u64,
    /// From the first creation's start to the last one's end.
    pub wall_us: u64,
    /// Blob writes still queued when the bench gave up waiting (0 when every blob was written).
    pub writes_left: u64,
}

/// The `name=value` fields of a line; with `rest`, that field takes the rest of the line.
fn fields<'a>(line: &'a str, rest: Option<&str>) -> Vec<(&'a str, &'a str)> {
    let (head, tail) = match rest.and_then(|r| line.find(&format!(" {r}="))) {
        Some(at) => (&line[..at], Some(&line[at + 1..])),
        None => (line, None),
    };
    head.split_whitespace()
        .chain(tail)
        .filter_map(|f| f.split_once('='))
        .collect()
}

fn field<'a>(fields: &[(&str, &'a str)], name: &str, line: &str) -> Result<&'a str, String> {
    fields
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| *v)
        .ok_or_else(|| format!("no {name}= in the bench's line {line:?}"))
}

fn number(fields: &[(&str, &str)], name: &str, line: &str) -> Result<u64, String> {
    let v = field(fields, name, line)?;
    v.parse()
        .map_err(|_| format!("{name}={v} is not a number in the bench's line {line:?}"))
}

/// Reads a pass from the bench's standard output. Lines that are not the bench's are ignored
/// (the test harness prints its own, and the start of the first line of the bench's); a pass without its result line, or whose creations do
/// not add up to what it picked, is an error.
pub fn parse_pass(stdout: &str) -> Result<PassOutput, String> {
    let mut pass = PassOutput::default();
    let (mut picked, mut result) = (None, false);
    // The test harness prints `test <name> ... ` without a line end before the test's own
    // output, so a line of the bench's can start anywhere in a line.
    let lines = stdout
        .lines()
        .filter_map(|l| l.find("PIPELINE-AB-").map(|at| l[at..].trim()));
    for line in lines {
        if let Some(rest) = line.strip_prefix("PIPELINE-AB-MADE ") {
            let f = fields(rest, None);
            pass.creations.push(Creation {
                us: number(&f, "us", line)?,
                ok: field(&f, "ok", line)? == "1",
                compute: match field(&f, "kind", line)? {
                    "compute" => true,
                    "graphics" => false,
                    other => return Err(format!("kind={other} in the bench's line {line:?}")),
                },
                samplers: number(&f, "samplers", line)? as u32,
                key: field(&f, "key", line)?.to_owned(),
            });
        } else if let Some(rest) = line.strip_prefix("PIPELINE-AB-PICKED ") {
            let f = fields(rest, None);
            pass.listed = number(&f, "listed", line)?;
            pass.matching = number(&f, "matching", line)?;
            picked = Some(number(&f, "picked", line)?);
        } else if let Some(rest) = line.strip_prefix("PIPELINE-AB-ADAPTER ") {
            let f = fields(rest, Some("name"));
            pass.adapter = Some(Adapter {
                vendor: field(&f, "vendor", line)?.to_owned(),
                device: field(&f, "device", line)?.to_owned(),
                name: field(&f, "name", line)?.to_owned(),
            });
        } else if let Some(rest) = line.strip_prefix("PIPELINE-AB-RESULT ") {
            let f = fields(rest, None);
            pass.loaded_with_blob = number(&f, "loaded_with_blob", line)?;
            pass.made_without_blob = number(&f, "made_without_blob", line)?;
            pass.wall_us = number(&f, "wall_us", line)?;
            pass.writes_left = number(&f, "writes_left", line)?;
            result = true;
        }
    }
    if !result {
        return Err("the bench printed no result line".to_owned());
    }
    match picked {
        Some(n) if n == pass.creations.len() as u64 => Ok(pass),
        Some(n) => Err(format!(
            "the bench picked {n} pipelines but timed {}",
            pass.creations.len()
        )),
        None => Err("the bench printed no PIPELINE-AB-PICKED line".to_owned()),
    }
}

/// The JSON string that starts at `s` (just after its opening quote), unescaped.
fn json_string(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
}

/// The test executable of `crate_name`'s library in cargo's `--message-format=json` output.
pub fn test_executable(messages: &str, crate_name: &str) -> Option<String> {
    let name = format!("\"name\":\"{crate_name}\"");
    messages
        .lines()
        .filter(|l| {
            l.contains("\"reason\":\"compiler-artifact\"")
                && l.contains("\"test\":true")
                && l.contains(&name)
                && l.contains("\"lib\"")
        })
        .filter_map(|l| {
            let at = l.find("\"executable\":\"")? + "\"executable\":\"".len();
            json_string(&l[at..])
        })
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "\
running 1 test
test pipeline::make::pipeline_ab_bench::bench ... PIPELINE-AB-PICKED listed=900 matching=500 picked=2 compute=1
PIPELINE-AB-ADAPTER vendor=10de device=2684 name=Some GPU Model 1
PIPELINE-AB-TRANSLATED stages=3 untranslated=0 us=12345
PIPELINE-AB-MADE us=1500 ok=1 kind=compute samplers=6 key=00112233445566778899aabbccddeeff
PIPELINE-AB-MADE us=820000 ok=0 kind=graphics samplers=0 key=ffeeddccbbaa99887766554433221100
PIPELINE-AB-RESULT loaded_with_blob=1 made_without_blob=1 wall_us=900000 threads=8 writes_left=0
ok
";

    #[test]
    fn a_pass_reads_as_the_bench_prints_it() {
        let p = parse_pass(PASS).unwrap();
        assert_eq!((p.listed, p.matching), (900, 500));
        assert_eq!(
            p.adapter,
            Some(Adapter {
                vendor: "10de".into(),
                device: "2684".into(),
                name: "Some GPU Model 1".into()
            })
        );
        assert_eq!(p.creations.len(), 2);
        assert_eq!(
            p.creations[0],
            Creation {
                us: 1500,
                ok: true,
                compute: true,
                samplers: 6,
                key: "00112233445566778899aabbccddeeff".into()
            }
        );
        assert!(!p.creations[1].ok && !p.creations[1].compute);
        assert_eq!(p.creations[1].us, 820_000);
        assert_eq!((p.loaded_with_blob, p.made_without_blob), (1, 1));
        assert_eq!((p.wall_us, p.writes_left), (900_000, 0));
    }

    #[test]
    fn a_pass_that_did_not_finish_is_an_error() {
        let cut: String = PASS
            .lines()
            .filter(|l| !l.starts_with("PIPELINE-AB-RESULT"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(parse_pass(&cut).unwrap_err().contains("no result line"));
        let one_lost: String = PASS
            .lines()
            .filter(|l| !l.contains("kind=graphics"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(parse_pass(&one_lost).unwrap_err().contains("picked 2"));
        assert!(parse_pass("").is_err());
    }

    #[test]
    fn a_bad_line_names_itself() {
        let bad = PASS.replace("us=1500", "us=fast");
        let e = parse_pass(&bad).unwrap_err();
        assert!(e.contains("us=fast"), "{e}");
        let bad = PASS.replace("kind=compute samplers", "kind=mesh samplers");
        assert!(parse_pass(&bad).unwrap_err().contains("kind=mesh"));
    }

    /// The bench's source prints every line this module reads, with the fields it reads.
    #[test]
    fn the_bench_prints_what_is_read() {
        let bench = include_str!("../bench/pipeline_ab_bench.rs");
        for printed in [
            "PIPELINE-AB-PICKED listed={listed} matching={matched} picked={} compute={computes}",
            "PIPELINE-AB-MADE us={us} ok={} kind={kind} samplers={samplers} key={}",
            "PIPELINE-AB-RESULT loaded_with_blob={loaded} made_without_blob={made} wall_us={} \
             threads={threads}",
            "writes_left={writes_left}",
            "PIPELINE-AB-ADAPTER vendor={:04x} device={:04x} name={}",
        ] {
            assert!(
                bench.contains(printed),
                "the bench does not print {printed:?}"
            );
        }
    }

    #[test]
    fn the_test_executable_is_found_in_cargos_messages() {
        let lib = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/crates/larp-gpu#0.1.0","target":{"kind":["lib"],"crate_types":["lib"],"name":"larp_gpu","src_path":"/w/src/lib.rs","test":true},"profile":{"opt_level":"3","test":true},"executable":"C:\\w\\target\\deps\\larp_gpu-1a2b.exe","fresh":false}"#;
        let other = lib
            .replace("larp_gpu", "larp_core")
            .replace("larp_core-1a2b", "x");
        let built = r#"{"reason":"compiler-artifact","target":{"kind":["lib"],"name":"larp_gpu"},"profile":{"test":false},"executable":null}"#;
        let messages = format!("{other}\n{built}\n{lib}\n{{\"reason\":\"build-finished\"}}\n");
        assert_eq!(
            test_executable(&messages, "larp_gpu").as_deref(),
            Some(r"C:\w\target\deps\larp_gpu-1a2b.exe")
        );
        assert_eq!(test_executable(built, "larp_gpu"), None);
    }

    #[test]
    fn json_strings_are_unescaped() {
        assert_eq!(
            json_string(r#"a\"b\\c\/d\u00e9"rest"#).as_deref(),
            Some("a\"b\\c/d\u{e9}")
        );
        assert_eq!(json_string("unterminated"), None);
    }
}
