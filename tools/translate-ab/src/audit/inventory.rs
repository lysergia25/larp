//! Every rule by hash and every replacement shader of a revision, from its files: what the audit
//! judges, and how to delete each rule from the files.

use std::collections::{BTreeMap, BTreeSet};

use super::tables;

/// The folder of the table files, and the file that declares the tables.
pub const BY_HASH_DIR: &str = "crates/larp-shader/src/emit/by_hash";
pub const BY_HASH_RS: &str = "crates/larp-shader/src/emit/by_hash.rs";
pub const SITES_TABLE: &str = "crates/larp-shader/src/emit/sites/table.rs";
pub const REPLACE_DIR: &str = "shaders/replace";

/// A table of rules by hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Table {
    Code,
    Table,
    Whole,
    IdleLdsReads,
    Alike,
    HalfWaveLds,
    BatchedLaneReads,
    CountedViews,
    ChosenSamplers,
    OwnBarriers,
    OrderedViews,
    ExchangedAdds,
    StrippedGone,
    UintBuffer,
    Sites,
}

/// What a program is looked up by in a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// The first 16 hex digits of the BLAKE3 of the container (`#hash` in a listing).
    Container,
    /// The first 16 hex digits of the BLAKE3 of the container's `DXIL` part (`~code`).
    Dxil,
    /// The length and FNV-1a of the program's GFX10 code (`code` lines): `<len>:<fnv>`.
    Gfx10,
}

/// Why a table's entries are there, from the doc comment of each table: what a change in a
/// program's output when one is deleted asks for before it is retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Purpose {
    /// The program does not translate (or not as intended) without it: a change while it still
    /// translates means larp grew a general path. An in-game check.
    Enabling,
    /// A driver refuses the program otherwise: only that vendor's device can tell.
    Driver,
    /// Correctness or look: an in-game check.
    Look,
    /// Performance: in-game stats.
    Perf,
    /// A feature (ray tracing): kept while the feature is on.
    Feature,
}

impl Table {
    pub const ALL: [Table; 15] = [
        Table::Code,
        Table::Table,
        Table::Whole,
        Table::IdleLdsReads,
        Table::Alike,
        Table::HalfWaveLds,
        Table::BatchedLaneReads,
        Table::CountedViews,
        Table::ChosenSamplers,
        Table::OwnBarriers,
        Table::OrderedViews,
        Table::ExchangedAdds,
        Table::StrippedGone,
        Table::UintBuffer,
        Table::Sites,
    ];

    /// As `by_hash.rs` names it.
    pub fn name(self) -> &'static str {
        match self {
            Table::Code => "CODE",
            Table::Table => "TABLE",
            Table::Whole => "WHOLE",
            Table::IdleLdsReads => "IDLE_LDS_READS",
            Table::Alike => "ALIKE",
            Table::HalfWaveLds => "HALF_WAVE_LDS",
            Table::BatchedLaneReads => "BATCHED_LANE_READS",
            Table::CountedViews => "COUNTED_VIEWS",
            Table::ChosenSamplers => "CHOSEN_SAMPLERS",
            Table::OwnBarriers => "OWN_BARRIERS",
            Table::OrderedViews => "ORDERED_VIEWS",
            Table::ExchangedAdds => "EXCHANGED_ADDS",
            Table::StrippedGone => "STRIPPED_GONE",
            Table::UintBuffer => "UINT_BUFFER",
            Table::Sites => "SITES",
        }
    }

    /// The file its entries are in, from the root of the checkout.
    pub fn file(self) -> String {
        let data = match self {
            Table::Code => "code",
            Table::Table => "rules",
            Table::UintBuffer => return BY_HASH_RS.to_owned(),
            Table::Sites => return SITES_TABLE.to_owned(),
            t => return format!("{BY_HASH_DIR}/{}.rs", t.name().to_lowercase()),
        };
        format!("{BY_HASH_DIR}/{data}.rs")
    }

    pub fn key_kind(self) -> KeyKind {
        match self {
            Table::Code => KeyKind::Gfx10,
            Table::Table => KeyKind::Dxil,
            _ => KeyKind::Container,
        }
    }
}

/// One rule: a table's entries for one key (several for `CODE`, one per stretch of the code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub table: Table,
    /// 16 hex digits, or `<len>:<fnv>` for `CODE`.
    pub key: String,
    /// What the entry says besides its key: the form (`LanePairs`), the LDS dwords, the
    /// overrides (`swizzle_exec`, `unread`), the stretches and hosts of a `CODE` rule.
    pub detail: String,
    /// A `CODE` rule of hosts with 32-lane waves only (`every_host: false`).
    pub wave32_only: bool,
    /// The comment of its (first) entry, or the program name a `TABLE` entry gives.
    pub note: String,
}

impl Rule {
    /// How the report names it: `whole:804b342cb4b9d1e9`.
    pub fn id(&self) -> String {
        format!("{}:{}", self.table.name().to_lowercase(), self.key)
    }

    /// See `Purpose`; a `TABLE` rule by its overrides.
    pub fn purpose(&self) -> Purpose {
        match self.table {
            Table::Code | Table::ChosenSamplers => Purpose::Enabling,
            Table::Table if self.detail.contains("unread") => Purpose::Enabling,
            Table::ExchangedAdds | Table::UintBuffer => Purpose::Driver,
            Table::BatchedLaneReads => Purpose::Perf,
            Table::Sites => Purpose::Feature,
            _ => Purpose::Look,
        }
    }
}

/// The rules of a revision, in table order and then file order, from the files `read` gives
/// by path. An error when a file is missing or an entry has no key: the audit would judge a
/// table it cannot see.
pub fn rules(read: &dyn Fn(&str) -> Option<String>) -> Result<Vec<Rule>, String> {
    let mut out: Vec<Rule> = Vec::new();
    for table in Table::ALL {
        let path = table.file();
        let text = read(&path).ok_or_else(|| format!("{path} is not in the revision"))?;
        if table == Table::UintBuffer {
            for key in tables::uint_buffer(&text)? {
                out.push(Rule {
                    table,
                    key,
                    detail: String::new(),
                    wave32_only: false,
                    note: "shadow and raster classifiers: tile flags through R32_UINT".to_owned(),
                });
            }
            continue;
        }
        for e in tables::entries(&text).map_err(|e| format!("{path}: {e}"))? {
            let rule = entry_rule(table, &e).map_err(|m| format!("{path}: {m} in {:?}", e.code))?;
            // A CODE rule's stretches: one rule.
            match out
                .iter_mut()
                .find(|r| r.table == table && r.key == rule.key)
            {
                Some(r) if table == Table::Code => r.detail = stretches(&r.detail, 1),
                Some(_) => return Err(format!("{path} names {} twice", rule.key)),
                None => out.push(rule),
            }
        }
    }
    Ok(out)
}

/// `every_host=true` with one more stretch: `every_host=true, 2 stretches`.
fn stretches(detail: &str, more: usize) -> String {
    let (base, n) = match detail.rsplit_once(", ") {
        Some((b, n)) => (b, n.trim_end_matches(" stretches").parse().unwrap_or(1)),
        None => (detail, 1),
    };
    format!("{base}, {} stretches", n + more)
}

/// The rule of one entry of a table's file.
fn entry_rule(table: Table, e: &tables::Entry) -> Result<Rule, String> {
    let hexes = tables::hex_literals(&e.code);
    let mut rule = Rule {
        table,
        key: String::new(),
        detail: String::new(),
        wave32_only: false,
        note: e.comment.clone(),
    };
    match table {
        Table::Code => {
            let len = tables::field(&e.code, "len").ok_or("no len")?;
            let len: usize = len.parse().map_err(|_| format!("len {len:?}"))?;
            let fnv = tables::field(&e.code, "fnv").ok_or("no fnv")?;
            let [fnv] = &tables::hex_literals(fnv)[..] else {
                return Err(format!("fnv {fnv:?}"));
            };
            let every = tables::field(&e.code, "every_host").ok_or("no every_host")?;
            rule.key = format!("{len}:{fnv}");
            rule.wave32_only = every == "false";
            rule.detail = format!("every_host={every}");
        }
        Table::Sites => {
            let hash = tables::field(&e.code, "hash").ok_or("no hash")?;
            rule.key = tables::hex_literals(hash).first().ok_or("no hash")?.clone();
        }
        _ => {
            rule.key = hexes.first().ok_or("no hash")?.clone();
            let rest = e
                .code
                .trim_start_matches('(')
                .split(',')
                .nth(1)
                .map(str::trim);
            match table {
                Table::Whole => {
                    let form = rest.ok_or("no form")?.trim_end_matches(')');
                    rule.detail = form.trim_start_matches("Rule::").to_owned();
                }
                Table::OwnBarriers => {
                    let dwords = rest.ok_or("no dwords")?.trim_end_matches(')').trim();
                    rule.detail = format!("{dwords} dwords");
                }
                Table::Table => {
                    let name = e.code.split('"').nth(1).ok_or("no name")?;
                    rule.note = name.to_owned();
                    let swizzle = tables::field(&e.code, "swizzle_exec") == Some("true");
                    let unread = tables::field(&e.code, "unread")
                        .is_some_and(|u| u.replace(' ', "") != "&[]");
                    let parts: Vec<&str> = [(swizzle, "swizzle_exec"), (unread, "unread")]
                        .into_iter()
                        .filter_map(|(on, n)| on.then_some(n))
                        .collect();
                    rule.detail = parts.join("+");
                }
                _ => {}
            }
        }
    }
    Ok(rule)
}

/// The files of `rules` deleted: each table file with the entries of the given rules cut, by
/// path (only the files that change). An error for a rule not found in its file.
pub fn delete(
    read: &dyn Fn(&str) -> Option<String>,
    gone: &[&Rule],
) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let tables: BTreeSet<Table> = gone.iter().map(|r| r.table).collect();
    for table in tables {
        let path = table.file();
        let text = read(&path).ok_or_else(|| format!("{path} is not in the revision"))?;
        let keys: Vec<String> = gone
            .iter()
            .filter(|r| r.table == table)
            .map(|r| r.key.clone())
            .collect();
        let edited = if table == Table::UintBuffer {
            tables::uint_buffer_without(&text, &keys)?
        } else {
            let mut spans = Vec::new();
            let mut found = BTreeSet::new();
            for e in tables::entries(&text)? {
                let key = entry_rule(table, &e)?.key;
                if keys.contains(&key) {
                    spans.push(e.span);
                    found.insert(key);
                }
            }
            if let Some(k) = keys.iter().find(|k| !found.contains(*k)) {
                return Err(format!("{path} has no entry {k}"));
            }
            tables::without(&text, &spans)
        };
        out.insert(path, edited);
    }
    Ok(out)
}

/// A replacement shader: `shaders/replace/<hash>.<stage>.hlsl` and the files beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    /// The container hash, 16 hex digits.
    pub hash: String,
    /// `compute` or `pixel`.
    pub stage: String,
    /// The kinds of file it has (`hlsl`, `interface`, `views`), sorted.
    pub files: BTreeSet<String>,
    /// Its header says it was made from the translation of the console program.
    pub from_translation: bool,
    /// The first comment line of its `.hlsl`.
    pub first_comment: String,
}

impl Replacement {
    /// The stage as a listing names it (`Cs`, `Ps`).
    pub fn listing_stage(&self) -> &'static str {
        match self.stage.as_str() {
            "pixel" => "Ps",
            "vertex" => "Vs",
            "mesh" => "Ms",
            _ => "Cs",
        }
    }
}

/// The replacements, from the file names in `shaders/replace` and their `.hlsl` text.
pub fn replacements(names: &[String], read: &dyn Fn(&str) -> Option<String>) -> Vec<Replacement> {
    let mut by: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for name in names {
        let name = name.rsplit('/').next().unwrap_or(name);
        let parts: Vec<&str> = name.split('.').collect();
        let [hash, stage, kind] = parts[..] else {
            continue;
        };
        if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            by.entry((hash.to_owned(), stage.to_owned()))
                .or_default()
                .insert(kind.to_owned());
        }
    }
    by.into_iter()
        .map(|((hash, stage), files)| {
            let head = read(&format!("{REPLACE_DIR}/{hash}.{stage}.hlsl")).unwrap_or_default();
            let first_comment = head
                .lines()
                .find_map(|l| l.trim_start().strip_prefix("//"))
                .map(|c| c.trim().to_owned())
                .unwrap_or_default();
            // The header's words, one space apart (its phrases may break across lines).
            let top = head.chars().take(3000).collect::<String>();
            let top = top.split_whitespace().collect::<Vec<_>>().join(" ");
            let from_translation = top.contains("translation of the console program")
                || top.contains("turned into HLSL");
            Replacement {
                hash,
                stage,
                files,
                from_translation,
                first_comment,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> BTreeMap<String, String> {
        let mut f = BTreeMap::new();
        let list = |entries: &str| format!("// data only\n&[\n{entries}]\n");
        for t in Table::ALL {
            if !matches!(t, Table::UintBuffer) {
                f.insert(t.file(), list(""));
            }
        }
        f.insert(
            Table::Whole.file(),
            list("    // CS_ShadowRenderTiledMiscCB (two waves).\n    (0x804b_342c_b4b9_d1e9, Rule::LanePairs),\n"),
        );
        f.insert(
            Table::Alike.file(),
            list("    // CS_A\n    0x0a5d_4f90_47b3_dce4,\n"),
        );
        f.insert(
            Table::HalfWaveLds.file(),
            list("    0x0a5d_4f90_47b3_dce4, // CS_A again\n"),
        );
        f.insert(
            Table::OwnBarriers.file(),
            list("    // CS_CollectTriangles_Meshlets\n    (0x1234_5678_9abc_def0, 8187),\n"),
        );
        f.insert(
            Table::Table.file(),
            list(
                "    // CS_Prefilter: a mip chain.\n    (\n        0xcdbe_f7a4_c5a6_bfb2,\n        \"2da4beb386509b77 CS_AlphTransmissionPrefilterMip\",\n        Rules { swizzle_exec: true, unread: &[] },\n    ),\n    (\n        0x1111_2222_3333_4444,\n        \"aaaaaaaaaaaaaaaa CS_Resolve\",\n        Rules { swizzle_exec: false, unread: &[Unread { join: 1, from: 2, regs: &[] }] },\n    ),\n",
            ),
        );
        f.insert(
            Table::Code.file(),
            "{\nconst W: &[u32] = &[1];\n&[\n    // Defrag scan.\n    Code { len: 2880, fnv: 0xbb0a_7864_d480_5479, from: 0xcc, to: 0x5dc, every_host: false, words: W },\n    Code { len: 768, fnv: 0x89a2_528d_b866_59d0, from: 0x10, to: 0x20, every_host: true, words: &[0] },\n    Code { len: 768, fnv: 0x89a2_528d_b866_59d0, from: 0x40, to: 0x48, every_host: true, words: &[0] },\n]\n}\n".to_owned(),
        );
        f.insert(
            Table::Sites.file(),
            list("    Entry {\n        hash: 0xf607_780a_a8e5_02d0,\n        sites: &[Site { entry: 0x438 }],\n    },\n"),
        );
        f.insert(
            BY_HASH_RS.to_owned(),
            "        uint_buffer: matches!(h, 0x9991e29feaa26e3e | 0x4e9b58cc637d9272)\n            .then_some((4, 480)),\n".to_owned(),
        );
        f
    }

    fn reader(f: &BTreeMap<String, String>) -> impl Fn(&str) -> Option<String> + '_ {
        |p| f.get(p).cloned()
    }

    #[test]
    fn each_table_is_read_with_its_keys_and_details() {
        let f = files();
        let r = rules(&reader(&f)).unwrap();
        let got: Vec<(String, &str, bool)> = r
            .iter()
            .map(|r| (r.id(), r.detail.as_str(), r.wave32_only))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "code:2880:bb0a7864d4805479".to_owned(),
                    "every_host=false",
                    true
                ),
                (
                    "code:768:89a2528db86659d0".to_owned(),
                    "every_host=true, 2 stretches",
                    false
                ),
                ("table:cdbef7a4c5a6bfb2".to_owned(), "swizzle_exec", false),
                ("table:1111222233334444".to_owned(), "unread", false),
                ("whole:804b342cb4b9d1e9".to_owned(), "LanePairs", false),
                ("alike:0a5d4f9047b3dce4".to_owned(), "", false),
                ("half_wave_lds:0a5d4f9047b3dce4".to_owned(), "", false),
                (
                    "own_barriers:123456789abcdef0".to_owned(),
                    "8187 dwords",
                    false
                ),
                ("uint_buffer:9991e29feaa26e3e".to_owned(), "", false),
                ("uint_buffer:4e9b58cc637d9272".to_owned(), "", false),
                ("sites:f607780aa8e502d0".to_owned(), "", false),
            ]
        );
        assert_eq!(r[0].note, "Defrag scan.");
        assert_eq!(
            r[2].note,
            "2da4beb386509b77 CS_AlphTransmissionPrefilterMip"
        );
        assert_eq!(r[4].note, "CS_ShadowRenderTiledMiscCB (two waves).");
        assert_eq!(r[6].note, "CS_A again");
    }

    #[test]
    fn purposes_follow_the_tables_doc_comments() {
        let f = files();
        let r = rules(&reader(&f)).unwrap();
        let by_id = |id: &str| r.iter().find(|r| r.id() == id).unwrap().purpose();
        assert_eq!(by_id("code:768:89a2528db86659d0"), Purpose::Enabling);
        assert_eq!(by_id("table:cdbef7a4c5a6bfb2"), Purpose::Look);
        assert_eq!(by_id("table:1111222233334444"), Purpose::Enabling);
        assert_eq!(by_id("whole:804b342cb4b9d1e9"), Purpose::Look);
        assert_eq!(by_id("uint_buffer:9991e29feaa26e3e"), Purpose::Driver);
        assert_eq!(by_id("sites:f607780aa8e502d0"), Purpose::Feature);
        let rule = |table| Rule {
            table,
            key: String::new(),
            detail: String::new(),
            wave32_only: false,
            note: String::new(),
        };
        assert_eq!(rule(Table::BatchedLaneReads).purpose(), Purpose::Perf);
        assert_eq!(rule(Table::ChosenSamplers).purpose(), Purpose::Enabling);
        assert_eq!(rule(Table::ExchangedAdds).purpose(), Purpose::Driver);
    }

    #[test]
    fn a_table_file_that_is_missing_is_an_error() {
        let mut f = files();
        f.remove(&Table::StrippedGone.file());
        assert!(rules(&reader(&f)).is_err());
    }

    #[test]
    fn deleting_rules_edits_only_their_files() {
        let f = files();
        let r = rules(&reader(&f)).unwrap();
        let pick = |id: &str| r.iter().find(|r| r.id() == id).unwrap();
        let gone = [
            pick("code:768:89a2528db86659d0"),
            pick("alike:0a5d4f9047b3dce4"),
            pick("uint_buffer:4e9b58cc637d9272"),
        ];
        let edited = delete(&reader(&f), &gone).unwrap();
        let mut names: Vec<&str> = edited.keys().map(String::as_str).collect();
        names.sort();
        assert_eq!(
            names,
            [
                BY_HASH_RS,
                Table::Alike.file().as_str(),
                Table::Code.file().as_str(),
            ]
        );
        // The edited files read back without those rules and with every other one.
        let mut after = f.clone();
        after.extend(edited);
        let left: Vec<String> = rules(&reader(&after))
            .unwrap()
            .iter()
            .map(Rule::id)
            .collect();
        let want: Vec<String> = r
            .iter()
            .map(Rule::id)
            .filter(|id| !gone.iter().any(|g| g.id() == *id))
            .collect();
        assert_eq!(left, want);
        // Same key in another table: still there.
        assert!(left.contains(&"half_wave_lds:0a5d4f9047b3dce4".to_owned()));
    }

    #[test]
    fn deleting_a_rule_that_is_not_there_is_an_error() {
        let f = files();
        let ghost = Rule {
            table: Table::Whole,
            key: "0000000000000001".into(),
            detail: String::new(),
            wave32_only: false,
            note: String::new(),
        };
        assert!(delete(&reader(&f), &[&ghost]).is_err());
    }

    #[test]
    fn replacements_are_grouped_by_hash_and_stage() {
        let names: Vec<String> = [
            "002e93a6cc2aa355.compute.hlsl",
            "002e93a6cc2aa355.compute.interface",
            "002e93a6cc2aa355.compute.views",
            "6871d6e4b3ac9a10.pixel.hlsl",
            "common.hlsli",
            "README.md",
        ]
        .map(String::from)
        .to_vec();
        let read = |p: &str| match p {
            "shaders/replace/002e93a6cc2aa355.compute.hlsl" => Some(
                "// CS_Thing, the translation of the console program, by hand.\nfloat4 x;\n"
                    .to_owned(),
            ),
            "shaders/replace/6871d6e4b3ac9a10.pixel.hlsl" => {
                Some("#include \"common.hlsli\"\n// Water, written anew.\n".to_owned())
            }
            _ => None,
        };
        let r = replacements(&names, &read);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].hash, "002e93a6cc2aa355");
        assert_eq!(r[0].stage, "compute");
        assert_eq!(
            r[0].files.iter().map(String::as_str).collect::<Vec<_>>(),
            ["hlsl", "interface", "views"]
        );
        assert!(r[0].from_translation);
        assert_eq!(
            r[0].first_comment,
            "CS_Thing, the translation of the console program, by hand."
        );
        assert_eq!(r[0].listing_stage(), "Cs");
        assert_eq!(r[1].listing_stage(), "Ps");
        assert!(!r[1].from_translation);
        assert_eq!(r[1].first_comment, "Water, written anew.");
    }
}
