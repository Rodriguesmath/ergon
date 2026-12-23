// ergon — módulos congelados (CONTRACTS.md define posse; NÃO editar lib.rs/types.rs)
pub mod analyze;
pub mod batch;
pub mod cli;
pub mod journal;
pub mod lexer;
pub mod parser;
pub mod runtime;
pub mod spill;
pub mod types;
pub mod verbs;

pub use analyze::analyze;
pub use cli::cli_main;
pub use parser::{grammar_ebnf, grammar_gbnf, parse};
pub use runtime::{resume, run, RunOpts};
