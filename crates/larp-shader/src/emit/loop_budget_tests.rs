//! The loop budget (`lower.rs` `LOOP_BUDGET`): one count per thread (an internal i32 global,
//! HLSL's `static`) that every limited loop of a compute program spends at each pass through
//! its latch, where limited loops nest and the group never meets; other programs are
//! translated as before, with no such variable.

use super::lower;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

const EXEC_LO: u32 = 126;
const VCC_LO: u32 = 106;
const V: u32 = 256;
const V_LSHLREV_B32: u32 = 0x1A;
const V_AND_B32: u32 = 0x1B;
const V_OR_B32: u32 = 0x1C;
const V_ADD_NC_U32: u32 = 0x25;
const V_CMP_EQ_U32: u32 = 0xC2;
const V_CMP_GT_U32: u32 = 0xC4;
const S_BRANCH: u32 = 0x02;
const S_CBRANCH_EXECZ: u32 = 0x08;
const S_CBRANCH_EXECNZ: u32 = 0x09;
const S_BARRIER: u32 = 0x0A;

const fn s_mov_b32(sdst: u32, src0: u32) -> u32 {
    0xBE80_0300 | sdst << 16 | src0
}
const fn s_and_b32(sdst: u32, src0: u32, src1: u32) -> u32 {
    0x8000_0000 | 0x0E << 23 | sdst << 16 | src1 << 8 | src0
}
/// SOPP with a branch offset in dwords from the next instruction.
const fn sopp(op: u32, offset: i16) -> u32 {
    0xBF80_0000 | op << 16 | offset as u16 as u32
}
const fn vop1_mov(vdst: u32, src0: u32) -> u32 {
    0x7E00_0200 | vdst << 17 | src0
}
const fn vop2(op: u32, vdst: u32, src0: u32, vsrc1: u32) -> u32 {
    op << 25 | vdst << 17 | (vsrc1 & 0xFF) << 9 | src0
}
const fn vopc(op: u32, src0: u32, vsrc1: u32) -> u32 {
    0x7C00_0000 | op << 17 | (vsrc1 & 0xFF) << 9 | src0
}
const fn inline(n: u32) -> u32 {
    128 + n
}

/// The start of every program here: s21 the group id, s[8:11] the output buffer, v2 a
/// per-lane value (`tid & 3 | group`) that the loops' own tests read, s20 the full exec.
fn start() -> Vec<u32> {
    let mut w = vec![s_mov_b32(21, 5), s_mov_b32(5, inline(0))];
    // s_load_dwordx4 s[8:11], s[4:5], 0
    w.extend([0x3D << 26 | 0x02 << 18 | 8 << 6 | 4 >> 1, 125 << 25]);
    w.extend([
        vop1_mov(1, inline(0)),
        vop1_mov(3, inline(0)),
        vop1_mov(6, inline(0)),
        vop2(V_AND_B32, 2, inline(3), V),
        vop2(V_OR_B32, 2, 21, V + 2),
        s_mov_b32(20, EXEC_LO),
    ]);
    w
}

/// The end of every program here: v4 (from v1 and v6) stored at the lane's place.
fn store() -> Vec<u32> {
    let mut w = vec![
        s_mov_b32(EXEC_LO, 20),
        vop2(V_LSHLREV_B32, 4, inline(8), V + 1),
        vop2(V_OR_B32, 4, V + 4, V + 6),
        vop1_mov(5, 21),
        vop2(V_LSHLREV_B32, 5, inline(6), V + 5),
        vop2(V_ADD_NC_U32, 5, V + 5, V),
        vop2(V_LSHLREV_B32, 5, inline(2), V + 5),
    ];
    // buffer_store_dword v4, v5, s[8:11], 0 offen
    w.extend([
        0xE000_0000 | 0x1C << 18 | 1 << 12,
        0x80 << 24 | (8 >> 2) << 16 | 4 << 8 | 5,
    ]);
    w.push(sopp(0x01, 0)); // s_endpgm
    w
}

/// Loop O (8 passes by a vector test, so limited, not counted) around loop I, which leaves
/// by a test of the lane's data: two limited loops, one inside the other.
fn nested() -> Vec<u32> {
    let mut w = start();
    w.extend([
        // O: header
        vop2(V_ADD_NC_U32, 6, inline(1), V + 6),
        s_mov_b32(22, EXEC_LO),
        // I: header
        vop2(V_ADD_NC_U32, 1, inline(1), V + 1),
        vopc(V_CMP_EQ_U32, inline(0), V + 2),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> I exit
        sopp(S_BRANCH, -5),       // I latch -> I header
        // I exit
        s_mov_b32(EXEC_LO, 22),
        vopc(V_CMP_GT_U32, inline(8), V + 6),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> O exit
        sopp(S_BRANCH, -12),      // O latch -> O header
    ]);
    w.extend(store());
    w
}

/// [`nested`] with a group barrier in loop O: the group meets inside the nest.
fn nested_meeting() -> Vec<u32> {
    let mut w = start();
    w.extend([
        // O: header
        vop2(V_ADD_NC_U32, 6, inline(1), V + 6),
        s_mov_b32(22, EXEC_LO),
        sopp(S_BARRIER, 0),
        // I: header
        vop2(V_ADD_NC_U32, 1, inline(1), V + 1),
        vopc(V_CMP_EQ_U32, inline(0), V + 2),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> I exit
        sopp(S_BRANCH, -5),       // I latch -> I header
        // I exit
        s_mov_b32(EXEC_LO, 22),
        vopc(V_CMP_GT_U32, inline(8), V + 6),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> O exit
        sopp(S_BRANCH, -13),      // O latch -> O header
    ]);
    w.extend(store());
    w
}

/// [`nested`] for waves of 64 lanes (exec and vcc 64 bits wide, kept in s[24:25] and
/// s[26:27]), with a write to group memory in loop O.
fn nested_lds64() -> Vec<u32> {
    const fn s_mov_b64(sdst: u32, src0: u32) -> u32 {
        0xBE80_0400 | sdst << 16 | src0
    }
    const fn s_and_b64(sdst: u32, src0: u32, src1: u32) -> u32 {
        0x8000_0000 | 0x0F << 23 | sdst << 16 | src1 << 8 | src0
    }
    let mut w = start();
    *w.last_mut().expect("start") = s_mov_b64(24, EXEC_LO);
    w.extend([
        // O: header
        vop2(V_ADD_NC_U32, 6, inline(1), V + 6),
        s_mov_b64(26, EXEC_LO),
        // ds_write_b32 v0, v1 (address v0, data v1)
        0xD800_0000 | 0x0D << 18,
        1 << 8,
        // I: header
        vop2(V_ADD_NC_U32, 1, inline(1), V + 1),
        vopc(V_CMP_EQ_U32, inline(0), V + 2),
        s_and_b64(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> I exit
        sopp(S_BRANCH, -5),       // I latch -> I header
        // I exit
        s_mov_b64(EXEC_LO, 26),
        vopc(V_CMP_GT_U32, inline(8), V + 6),
        s_and_b64(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> O exit
        sopp(S_BRANCH, -14),      // O latch -> O header
    ]);
    let mut end = store();
    end[0] = s_mov_b64(EXEC_LO, 24);
    w.extend(end);
    w
}

/// Loop A, then loop B: two limited loops, neither inside the other.
fn one_after_another() -> Vec<u32> {
    let mut w = start();
    w.extend([
        // A: header
        vop2(V_ADD_NC_U32, 1, inline(1), V + 1),
        vopc(V_CMP_EQ_U32, inline(0), V + 2),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> A exit
        sopp(S_BRANCH, -5),       // A latch -> A header
        // A exit
        s_mov_b32(EXEC_LO, 20),
        // B: header
        vop2(V_ADD_NC_U32, 6, inline(1), V + 6),
        vopc(V_CMP_GT_U32, inline(8), V + 6),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> B exit
        sopp(S_BRANCH, -5),       // B latch -> B header
    ]);
    w.extend(store());
    w
}

/// Loop C: one block that branches back to itself while some lane's data test holds (a
/// limited loop whose header is its own latch).
fn self_loop() -> [u32; 4] {
    [
        vop2(V_ADD_NC_U32, 1, inline(1), V + 1),
        vopc(V_CMP_EQ_U32, inline(0), V + 2),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECNZ, -4), // C latch -> C header
    ]
}

/// Loop A (two blocks), then loop C (one block): two limited loops, neither inside the other.
fn self_loop_after_another() -> Vec<u32> {
    let mut w = start();
    w.extend([
        // A: header
        vop2(V_ADD_NC_U32, 6, inline(1), V + 6),
        vopc(V_CMP_GT_U32, inline(8), V + 6),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> A exit
        sopp(S_BRANCH, -5),       // A latch -> A header
        // A exit
        s_mov_b32(EXEC_LO, 20),
    ]);
    w.extend(self_loop());
    w.extend(store());
    w
}

/// Loop O (8 passes by a vector test) around loop C (one block): two limited loops, one
/// inside the other.
fn self_loop_inside_another() -> Vec<u32> {
    let mut w = start();
    w.extend([
        // O: header
        vop2(V_ADD_NC_U32, 6, inline(1), V + 6),
        s_mov_b32(22, EXEC_LO),
    ]);
    w.extend(self_loop());
    w.extend([
        // C exit
        s_mov_b32(EXEC_LO, 22),
        vopc(V_CMP_GT_U32, inline(8), V + 6),
        s_and_b32(EXEC_LO, EXEC_LO, VCC_LO),
        sopp(S_CBRANCH_EXECZ, 1), // -> O exit
        sopp(S_BRANCH, -11),      // O latch -> O header
    ]);
    w.extend(store());
    w
}

/// `words` as a wave32 compute program of 64 threads, lowered.
fn lower(words: &[u32]) -> lower::Lowered {
    lower_with(words, false, 0)
}

/// `words` as a compute program of 64 threads in waves of 64 lanes with `wave64` (else 32)
/// and `lds` blocks of 512 bytes of group memory, lowered.
fn lower_with(words: &[u32], wave64: bool, lds: u32) -> lower::Lowered {
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 8,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            // 5 user SGPRs (s0..s4), the group id in s5, the group memory
            rsrc2: 5 << 1 | 1 << 7 | lds << 15,
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res =
        resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    })
    .expect("lower")
}

/// The thread's own variables named `name`, with their stores.
fn named(l: &lower::Lowered, name: &str) -> Vec<usize> {
    l.private_stores
        .iter()
        .filter(|(n, _)| n == name)
        .map(|&(_, s)| s)
        .collect()
}

/// Both back edges of a nest spend the one count: a count of its own per loop (or one that
/// starts over on each entry into the inner loop) would let the limits multiply again.
#[test]
fn nested_loops_share_one_count_per_thread() {
    let l = lower(&nested());
    assert_eq!(
        named(&l, lower::LOOP_BUDGET_VAR),
        [2],
        "one budget, two stores to it (one where each back edge spends): {:?}",
        l.private_stores
    );
}

/// Limited loops that do not nest keep their translation: no budget, no store. (Both loops
/// are limited: the same loops nested get the budget, `nested_loops_share_one_count_per_thread`.)
#[test]
fn loops_one_after_another_have_no_budget() {
    let l = lower(&one_after_another());
    assert_eq!(
        named(&l, lower::LOOP_BUDGET_VAR),
        Vec::<usize>::new(),
        "{:?}",
        l.private_stores
    );
}

/// A loop of one block (its header is its own latch) after another loop is not inside it:
/// the walk for its body stops at its header, as for any other loop. (Its twin inside the
/// other loop gets the budget, `self_loop_inside_another_shares_one_count`.)
#[test]
fn self_loop_after_another_has_no_budget() {
    let l = lower(&self_loop_after_another());
    assert_eq!(
        named(&l, lower::LOOP_BUDGET_VAR),
        Vec::<usize>::new(),
        "{:?}",
        l.private_stores
    );
}

/// A loop of one block inside another loop is still a nest.
#[test]
fn self_loop_inside_another_shares_one_count() {
    let l = lower(&self_loop_inside_another());
    assert_eq!(
        named(&l, lower::LOOP_BUDGET_VAR),
        [2],
        "one budget, two stores to it (one where each back edge spends): {:?}",
        l.private_stores
    );
}

/// A nest in which the group meets has no budget: a thread stopped by it would leave the
/// others waiting at the barrier. (Without the barrier the nest has it,
/// `nested_loops_share_one_count_per_thread`.)
#[test]
fn a_nest_where_the_group_meets_has_no_budget() {
    let l = lower(&nested_meeting());
    assert_eq!(
        named(&l, lower::LOOP_BUDGET_VAR),
        Vec::<usize>::new(),
        "{:?}",
        l.private_stores
    );
}

/// A wave64 nest that writes group memory: on a host of 64-lane waves it has the budget; on
/// one of 32-lane waves the translation makes the group meet before each access of group
/// memory (the console wave's two host waves), so it has none.
#[test]
fn a_nest_where_the_translation_makes_the_group_meet_has_no_budget() {
    let lowered = |host_wave32: bool| {
        let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
        let l = lower_with(&nested_lds64(), true, 1);
        lower::TEST_HOST_WAVE32.set(was);
        named(&l, lower::LOOP_BUDGET_VAR)
    };
    assert_eq!(lowered(false), [2], "on a host of 64-lane waves");
    assert_eq!(
        lowered(true),
        Vec::<usize>::new(),
        "on a host of 32-lane waves"
    );
}
