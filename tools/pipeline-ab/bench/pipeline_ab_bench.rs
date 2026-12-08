//! pipeline-ab's bench (tools/pipeline-ab): makes the host pipelines a warm start makes, through
//! the game's own path (`HostPipeline::new`: root signature, blob read, `Create*PipelineState`
//! with the blob as `CachedPSO`), and times each creation. No title runs.
//!
//! The tool copies this file into a worktree of the revision it measures, beside `make.rs`, and
//! declares it there as a test module, because it needs `make`'s private items. It is never
//! committed to larp. It reads the environment the tool sets:
//!
//! - `LARP_PIPELINE_AB_DIR`: a pipelines folder (the lists, and the blobs once written). The
//!   lists are appended to, so it must be a copy.
//! - `LARP_PIPELINE_AB_N`, `LARP_PIPELINE_AB_SKIP`: how many to make, after skipping that many
//!   in list order.
//! - `LARP_PIPELINE_AB_KIND`: `compute`, `drawn` (graphics pipelines drawn in an earlier run) or
//!   `both`, as a warm start picks them.
//! - `LARP_PIPELINE_AB_THREADS`: creation threads.
//! - `LARP_PIPELINE_AB_SHADER_CACHE`: a translation cache folder (translations are not timed).
//!
//! It prints the lines the tool reads (`tools/pipeline-ab/src/output.rs`).

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::Shader;
use super::super::blobs;
use super::super::host::HostPipeline;
use super::Pending;

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set (pipeline-ab sets it)"))
}

fn number(name: &str) -> usize {
    let v = var(name);
    v.trim()
        .parse()
        .unwrap_or_else(|_| panic!("{name}={v} is not a number"))
}

#[test]
#[ignore = "pipeline-ab's bench: run by tools/pipeline-ab, needs a GPU"]
fn bench() {
    let dir = PathBuf::from(var("LARP_PIPELINE_AB_DIR"));
    let n = number("LARP_PIPELINE_AB_N");
    let skip = number("LARP_PIPELINE_AB_SKIP");
    let threads = number("LARP_PIPELINE_AB_THREADS").max(1);
    let kind = var("LARP_PIPELINE_AB_KIND");
    assert!(
        matches!(kind.as_str(), "compute" | "drawn" | "both"),
        "LARP_PIPELINE_AB_KIND={kind}"
    );

    blobs::use_pipeline_cache(dir.clone());
    crate::shader_cache::use_shader_cache(PathBuf::from(var("LARP_PIPELINE_AB_SHADER_CACHE")));
    crate::shader_replace::open().expect("replacement shaders (LARP_SHADER_REPLACE)");

    // The pipelines a warm start makes, in list order.
    let drawn: HashSet<String> = super::super::created::drawn();
    let (mut listed, mut matched) = (0usize, 0usize);
    let mut picked: Vec<Arc<Pending>> = Vec::new();
    super::super::created::read_listed(&dir, |p| {
        let p = Arc::new(p);
        listed += 1;
        let wanted = super::left_out(&p.shaders).is_none()
            && match kind.as_str() {
                "compute" => p.computes(),
                "drawn" => !p.computes() && drawn.contains(p.key()),
                _ => p.computes() || drawn.contains(p.key()),
            };
        if wanted {
            matched += 1;
            if matched > skip && matched <= skip + n {
                picked.push(p.clone());
            }
        }
        p
    })
    .unwrap_or_else(|e| panic!("reading the lists in {}: {e}", dir.display()));
    let computes = picked.iter().filter(|p| p.computes()).count();
    println!(
        "PIPELINE-AB-PICKED listed={listed} matching={matched} picked={} compute={computes}",
        picked.len()
    );
    assert!(
        !picked.is_empty(),
        "no listed pipeline matches (kind {kind}, skip {skip})"
    );

    let host = crate::host::host().expect("a D3D12 device");
    adapter(&host.device);

    // Translations first, so that a creation's time is the root signature, the blob's read and
    // the driver's call.
    let began = Instant::now();
    let shaders: Vec<&Arc<Shader>> = picked.iter().flat_map(|p| p.shaders.iter()).collect();
    let next = AtomicUsize::new(0);
    let untranslated = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(s) = shaders.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if s.translated().is_none() {
                        untranslated.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    println!(
        "PIPELINE-AB-TRANSLATED stages={} untranslated={} us={}",
        shaders.len(),
        untranslated.into_inner(),
        began.elapsed().as_micros()
    );

    let (loaded0, made0) = (
        blobs::LOADED.load(Ordering::Relaxed),
        blobs::MADE.load(Ordering::Relaxed),
    );
    let queue = Mutex::new(picked.iter().cloned().collect::<VecDeque<Arc<Pending>>>());
    let began = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let Some(p) = queue.lock().unwrap().pop_front() else {
                        break;
                    };
                    let started = Instant::now();
                    let made = HostPipeline::new(&p.shaders, p.graphics.as_deref(), false);
                    let us = started.elapsed().as_micros();
                    let ok = made.is_some();
                    // Kept, as a warm start keeps them.
                    let _ = p.made.set(made);
                    let samplers: usize = p
                        .shaders
                        .iter()
                        .filter_map(|s| s.translated())
                        .map(|t| t.host.static_samplers.len())
                        .sum();
                    let kind = if p.computes() { "compute" } else { "graphics" };
                    println!(
                        "PIPELINE-AB-MADE us={us} ok={} kind={kind} samplers={samplers} key={}",
                        u8::from(ok),
                        p.key()
                    );
                }
            });
        }
    });
    let wall = began.elapsed();
    let loaded = blobs::LOADED.load(Ordering::Relaxed) - loaded0;
    let made = blobs::MADE.load(Ordering::Relaxed) - made0;
    // Every blob on disk before the process ends, for the next pass to read.
    let waited = Instant::now();
    while blobs::queued_writes() > 0 && waited.elapsed() < Duration::from_secs(300) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let writes_left = blobs::queued_writes();
    blobs::end();
    println!(
        "PIPELINE-AB-RESULT loaded_with_blob={loaded} made_without_blob={made} wall_us={} threads={threads} \
         writes_left={writes_left}",
        wall.as_micros()
    );
}

/// Prints the adapter the device is on, as the driver reports it: under Wine, Wine's own dxgi
/// reports vendor 0, and code that asks for NVIDIA then takes another path than in the game.
fn adapter(device: &windows::Win32::Graphics::Direct3D12::ID3D12Device) {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
    };
    // SAFETY: plain calls on live objects.
    let desc = unsafe {
        CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()))
            .and_then(|a| a.GetDesc1())
    };
    match desc {
        Ok(d) => {
            let name = String::from_utf16_lossy(&d.Description);
            println!(
                "PIPELINE-AB-ADAPTER vendor={:04x} device={:04x} name={}",
                d.VendorId,
                d.DeviceId,
                name.trim_end_matches('\0').trim()
            );
        }
        Err(e) => println!("PIPELINE-AB-ADAPTER vendor=unknown device=unknown name=({e})"),
    }
}
