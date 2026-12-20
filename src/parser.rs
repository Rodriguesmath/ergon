//! FRONT (impl-front): parser — SPEC §2 EBNF. Substituir os stubs.
use crate::types::{ErrJson, Script};

pub fn parse(src: &str) -> Result<Script, ErrJson> {
    let _ = src;
    Err(ErrJson { line: 0, rule: "parse".into(), expected: "script".into(), got: "stub".into(), blocked_effect: "all".into(), fix_hint: "parser não implementado".into() })
}

pub fn grammar_ebnf() -> &'static str { "EBNF: stub (impl-front)" }
pub fn grammar_gbnf() -> &'static str { "GBNF: stub (impl-front)" }
