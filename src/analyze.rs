//! FRONT (impl-front): análise estática — SPEC §1 pipeline + §5 grants/conflitos.
use crate::types::{Plan, Script};

pub fn analyze(s: &Script) -> Plan {
    Plan { lang: s.lang, steps: vec![], conflicts: vec![], errors: vec![], gates: vec![] }
}
