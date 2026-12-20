//! BACK (impl-back): executor — SPEC §1 pipeline, §4-§7. Substituir os stubs.
use crate::types::{Plan, RunResult, Script};

pub use crate::types::RunOpts;

pub fn run(script: &Script, plan: &Plan, opts: &RunOpts) -> RunResult {
    let _ = (script, plan, opts);
    RunResult { code: 3, out: "{\"code\":3,\"error\":{\"rule\":\"runtime\",\"fix_hint\":\"stub\"}}".into() }
}

pub fn resume(script: &Script, plan: &Plan, from_step: usize, opts: &RunOpts) -> RunResult {
    let _ = (script, plan, from_step, opts);
    RunResult { code: 3, out: "{\"code\":3,\"error\":{\"rule\":\"runtime\",\"fix_hint\":\"stub\"}}".into() }
}
