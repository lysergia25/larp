# translate-ab

Which shader programs does my change translate differently? `translate-ab` translates the
title's shader file with a base and a head revision and tells you which programs emit different
DXIL (how many bytes more or less), which no longer translate, and which newly do: the "DXIL byte
delta" a `shader` PR needs, for both wave32 (NVIDIA, the default) and wave64 (AMD). With `--time`
it also times the changed programs, against a sample of unchanged ones that shows the noise.

It is a standalone tool (its own `Cargo.toml` and `Cargo.lock`, outside the workspace: CI does not
build it). It needs your own copy of the game's shader file (never commit it) and a larp checkout
with this directory in both revisions you compare (base it on a recent `main`).

```sh
# From a larp checkout:
cargo run --release --manifest-path tools/translate-ab/Cargo.toml -- \
    --base main --head HEAD /path/to/shaders.rpf
# Wave64 as well, or only:
... --host both     # nvidia first, then amd
... --host amd
# Time the changed programs (three alternating runs per revision) and sample unchanged ones:
... --time
# Under `git bisect run`: exit 1 when the head's changed + sampled programs take > 10% longer
... --time --fail-if-slower 10%
```

The report is markdown for the PR: the passes' wall times, the programs whose output changed
(count and the largest 20 with sizes), failures gained and lost with the reason, and with `--time`
the timing of the changed programs and of the sample (median, min - max, and how far unchanged
programs moved by themselves: a change within that is not one).

## Cost

Measured on the title's shader file (26,084 programs) on a 32-thread desktop, the tool held to
16 of its threads, otherwise idle at the start:

- a docs-only head (`--host both --time`): 0.5 s, nothing built or run;
- a head that changes `larp-game` only, so both sides are built and translated, nothing cached
  (`--host both --time`): 7 min 27 s; of that, each full pass 1 min 37-38 s (four), the timed
  runs 9 s (nvidia) and 13 s (amd), both builds about 35 s;
- one executable on both sides (`--base-exe`/`--head-exe`, `--host both`, nothing built):
  6 min 34 s;
- cached: 0.3 s, before the shader file was keyed by its bytes; reading them for the key adds
  0.27-0.55 s (BLAKE3 on one thread over its 411.7 MB, five reads, the first the slowest) to
  every run the keys alone do not settle, cached or not.

Each side is one full translation plus a build of `translate-native` in a worktree of the
revision, into a target folder of its own (`--locked`, so by the revision's own lock file).
`--time` adds `--runs` x 2 translations of the changed programs and 20 sampled ones.

Passes are kept on disk (`--cache <dir>`, default `translate-ab` in your cache folder, `--no-cache`
to skip) by two keys read from the revision's files with git, without building it:

- the key larp's own shader cache goes by: the translator's sources (`larp_shader::sources()`),
  `shader_cache.rs`, the version, and the rules by hash;
- the build key: git's ids of what `translate-native` is built from besides those (`larp-game`,
  which finds and unpacks the containers, `larp-core`, `larp-formats`, `larp-tracy`,
  `crates/larp-shader/Cargo.toml`, this directory with its `Cargo.lock`, `rust-toolchain.toml`
  and the root `Cargo.toml`);

plus the host, `--jobs`, the `LARP_*` and `RUSTFLAGS` variables, and the shader file's path and
BLAKE3 digest of its bytes (not its size and modification time: a `touch` is the same input, other
bytes of the same length written within a second are not). So:

- two revisions with both keys equal (a docs, app or test-only change outside those crates) are
  reported "translation unchanged (same shader key ..., same build inputs)" in a fraction of a
  second, with nothing built or run; when only the build key differs (a `larp-game` change, say)
  both sides are built and run;
- a revision that translates and builds as one you already ran is not translated or built again
  (the second PR against the same `main` costs one pass).

Times in a cached pass are those of the run that made it.

## The translator it runs

`translate-native` (`src/bin/translate-native.rs`) is the translation half of
`larp translate --list` as a plain program that builds on Linux and Windows: it reads the same
containers and runs the same `larp-shader` code with the same host profile
(`LARP_HOST_MAX_WAVE`). Unlike `larp translate` it prints, per program, a `time` line and a
`dxil <bytes> B <hash>` line, and takes `--only <file>` (the containers to translate); larp has
neither. It does not replace shaders, validate, or create host pipelines, so a change to the
replacement shaders alone (`shaders/`) shows no difference here. Compared with a `larp.exe`
patched to print the same lines (not upstream's) under Wine on the title's shader file, every one
of the 25,689 emitted programs had the same size and hash, and the failures were the same. Keep
it in step with `apps/larp/src/translate.rs` when that changes what is translated.

Why not `larp.exe` itself: under Wine its allocations serialize on the process heap (a full pass
used about 6 of 32 cores and took 821 s; natively 135 s). Timings from `translate-native` are
Linux's or Windows' own, not the game's.

`translate-native` translates every container and lists only byte-identical copies as
duplicates; a program is known by its container's hash, its code's hash and its stage. `larp
translate` translates one container per DXIL code, but most rules are keyed by the whole
container, so two containers with the same code can emit differently and both are compared. In
the title's shader file every container that shares its code with another is a byte-identical
copy (614 of 26,503), so this costs nothing there. To check that a pass is the same in every run
after changing `translate-native`, compare one executable with itself (an A/A run): the report
must say "0 of ... programs emitted by both changed" and no failures gained or lost.

```sh
cargo build --release --manifest-path tools/translate-ab/Cargo.toml --bin translate-native
cargo run --release --manifest-path tools/translate-ab/Cargo.toml -- --base HEAD --head HEAD \
    --base-exe tools/translate-ab/target/release/translate-native \
    --head-exe tools/translate-ab/target/release/translate-native /path/to/shaders.rpf
```

`--jobs` sets the worker threads of the full passes (default: all cores); `--bench-jobs` those of
the timed runs (default 4: fewer threads steady the times of single programs).

Each run puts its worktrees, builds and files in a new folder of its own,
`translate-ab-<pid>-<nanoseconds>` in `--work` (default: the temp folder), which it names on
start and removes whole at the end; nothing else in `--work` is touched. With `--keep` and
`--work`, it uses `--work` itself and removes nothing, so the next such run builds incrementally.
Ctrl-C and `kill` end the builds and runs the tool started and remove its worktrees and folder
(Unix). A second Ctrl-C, a `kill -9`, or any stop on Windows leaves them: delete the folder it
named and run `git worktree prune`.

The cache keeps the 20 passes and the 20 executables used last and removes older ones; delete the
folder to empty it.

It builds for Windows (`cargo xwin build --target x86_64-pc-windows-msvc`) but has not been run
there.

## rule-audit

Which rules by hash (`crates/larp-shader/src/emit/by_hash/`, `emit/sites/table.rs`, and
`UINT_BUFFER` in `emit/by_hash.rs`) and which replacement shaders (`shaders/replace/`) does the
title no longer need? `rule-audit` (`src/bin/rule-audit.rs`, same crate) answers for one revision:

```sh
# From a larp checkout:
cargo run --release --manifest-path tools/translate-ab/Cargo.toml --bin rule-audit -- \
    --rev main --out /tmp/rule-audit /path/to/shaders.rpf
```

It writes `<out>.md` (the report), `<out>.tsv` (one row per rule and per replacement: rule, kind,
key, in archive nvidia/amd, changed / failures gained, verdict, evidence) and `<out>-checks.md`
(the in-game checks). A rule is a table's entries for one key (a `CODE` program's stretches are
one rule). Verdicts:

- DEAD: no program of the shader files scanned has its key (container hash, `~code` hash, or the
  length and FNV-1a of the GFX10 code). Only as true as the files scanned: the report names them.
- REDUNDANT: deleting it changes no program's DXIL (size and BLAKE3) or failure, on any host.
- NEEDED-TO-TRANSLATE: deleting it makes a program fail on some host (the reason is given).
- ACTIVE: deleting it changes what a program emits, which still translates: a check in game, by
  the table's purpose (look, enabling, perf, needs device). A rule whose program translates only
  without it is ACTIVE too.
- KEEP: a `SITES` entry that is present (the ray-tracing feature; never deleted).

Replacements are judged by the revision's own pass (`translate-native` never replaces): DEAD (no
program has the hash and stage), NEEDED-TO-TRANSLATE (the original fails on a host), BLOCKED (it
traces rays, `.views`, and `SITES` has no entry for it) or TRANSLATES (a candidate for an in-game
A/B with the original).

How: it builds the revision in a worktree of its own with this directory of `--tool-rev`
(default `HEAD`) in place of the revision's (so `translate-native` prints the `code` and `rules`
lines it needs), translates every program once per host, and checks its inventory of the tables
against what `larp_shader::emit::rules_for` says applies to each container. Then it deletes rules
from the tables and builds again: every rule is looked up by its program's own key, so a rule
changes its own programs and no other (larp's shader cache relies on the same), and one build
can delete many rules at once as long as no program has two of them deleted: the rules are
spread over the fewest such variants (a program with three rules needs three). Each variant is
translated only on the containers its deleted rules match, and a program there that no deleted
rule matches must come out as it did; when one does not, or the inventory and `rules_for`
disagree, the report says so under Warnings and the exit status is 2.

Deleting a rule is a text edit of the table's file: each file is one `&[...]` list (in
`code.rs`, the last list of a block that declares constants first), and an entry is the text
between two commas of that list: a hex literal (the lists), a tuple (`WHOLE`, `OWN_BARRIERS`,
`TABLE`) or a struct (`CODE`, `SITES`); its text and its comma are cut, comments stay.
`UINT_BUFFER` is the `matches!(h, ...)` pattern in `by_hash.rs`, rewritten without the hash
(`false` when none is left). Constants only deleted entries used (`DEFRAG_SCAN`,
`POPS_NOTHING_TO_WAIT_FOR`) become unused: a warning, not an error. `SITES` entries are not
deleted (`sites_before` numbers sites by their place in the table).

Executables and passes are kept in `--cache` (default: the translate-ab cache folder) by the
same keys as translate-ab's, the edited tables included, so a second audit of the same revision
runs nothing.

Not covered: what the hash tables of `larp-gpu` do at run time (`indirect.rs`, `draw.rs`,
`dof.rs`, ...), validation and pipelines (`translate-native` emits DXIL only), and whether a
program absent from these files is in another build of the title.
