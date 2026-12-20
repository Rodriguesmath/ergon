//! BACK: spill — SPEC §5, §4 exec. Valor >15 linhas ou >2KB vira arquivo + referencia.

use std::path::{Path, PathBuf};

pub const MAX_LINES: usize = 15;
pub const MAX_BYTES: usize = 2048;

/// true se excede 15 linhas OU 2KB (limite de inline).
pub fn oversize(s: &str) -> bool {
    s.lines().count() > MAX_LINES || s.len() > MAX_BYTES
}

/// Inline: primeiras 15 linhas E corte em 2KB (sem quebrar UTF-8).
pub fn inline(s: &str) -> String {
    let mut out = String::new();
    for (i, l) in s.lines().take(MAX_LINES).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(l);
    }
    if out.len() > MAX_BYTES {
        // maior fronteira de char <= MAX_BYTES
        let mut cut = MAX_BYTES;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

/// Escreve spill em <state_dir>/runs/<run_id>/<nome> e devolve o path da referencia.
/// SEC-004: O_NOFOLLOW no final; SEC-007: create_new na 1ª escrita do run.
pub fn write(state_dir: &Path, run_id: &str, nome: &str, conteudo: &str) -> Result<PathBuf, String> {
    if !crate::journal::valid_run_id(run_id) {
        return Err(format!("run_id inválido: {run_id}"));
    }
    // nome limpo: sem / ou .. (chamadas internas usam stepN/return)
    if nome.is_empty() || nome.contains('/') || nome.contains("..") || nome.starts_with('.') {
        return Err(format!("nome de spill inválido: {nome}"));
    }
    let dir = state_dir.join("runs").join(run_id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("spill dir: {e}"))?;
    let path = dir.join(nome);
    let mut oo = std::fs::OpenOptions::new();
    oo.write(true).create(true).truncate(true);
    let first = !path.exists();
    if first {
        oo.create_new(true);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        oo.custom_flags(0x20000); // O_NOFOLLOW
    }
    let mut f = oo.open(&path).map_err(|e| format!("spill write: {e}"))?;
    use std::io::Write as _;
    f.write_all(conteudo.as_bytes())
        .and_then(|_| f.flush())
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("spill write: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiares() {
        let pequeno = (0..15).map(|i| format!("linha{i}")).collect::<Vec<_>>().join("\n");
        assert!(!oversize(&pequeno));
        let grande = (0..16).map(|i| format!("linha{i}")).collect::<Vec<_>>().join("\n");
        assert!(oversize(&grande));
        // 2KB sem newline
        let kb = "x".repeat(2049);
        assert!(oversize(&kb));
        assert!(!oversize(&"x".repeat(2048)));
    }

    #[test]
    fn corte_inline() {
        let grande = (0..30).map(|i| format!("linha{i}")).collect::<Vec<_>>().join("\n");
        let inc = inline(&grande);
        assert_eq!(inc.lines().count(), 15);
        assert!(inc.starts_with("linha0\nlinha1"));
        // multibyte: nao quebrar char na fronteira
        let uni = "á".repeat(2000); // 4000 bytes, 1 linha
        let inc = inline(&uni);
        assert!(inc.len() <= MAX_BYTES);
        assert!(inc.chars().all(|c| c == 'á'));
    }
}
