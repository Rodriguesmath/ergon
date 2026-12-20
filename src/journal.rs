//! BACK: journal JSONL append-only + sha256 (std-only) + checkpoint — SPEC §7, CONTRACTS 15/16.
//! Registro COMPLETO após o efeito com fsync; checkpoint fsync antes do passo N+1.

use crate::types::{JournalRecord, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

// ===== sha256 (std-only, ~80 linhas) =====
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    // padding: 0x80 + zeros ate 56 mod 64 + comprimento em bits BE
    let bits = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for blk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([blk[i * 4], blk[i * 4 + 1], blk[i * 4 + 2], blk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// args_hash = "sha256:" + hex(sha256(verb + effect + json(args))) — dedupe do passo.
pub fn args_hash(verb: &str, effect: &str, args: &Value) -> String {
    let concat = format!("{verb}|{effect}|{}", args.to_json());
    format!("sha256:{}", sha256_hex(concat.as_bytes()))
}

// ===== Journal (JSONL append-only) =====
pub struct Journal {
    file: File,
    pub next_seq: u64,
}

/// SEC-007: run_id válido = ^r-[0-9a-f]{12}$ — antes de QUALQUER join
pub fn valid_run_id(s: &str) -> bool {
    let Some(hex) = s.strip_prefix("r-") else { return false };
    hex.len() == 12 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// abre escrita com O_NOFOLLOW no componente final (SEC-004); create_new na 1ª escrita (SEC-007)
fn open_write_nofollow(path: &Path, create: bool, create_new: bool, truncate: bool, append: bool) -> Result<File, String> {
    let mut oo = OpenOptions::new();
    oo.write(true).create(create).create_new(create_new).truncate(truncate).append(append);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        oo.custom_flags(0x20000); // O_NOFOLLOW
    }
    oo.open(path).map_err(|e| format!("open {}: {e}", path.display()))
}

impl Journal {
    pub fn open(state_dir: &Path, run_id: &str) -> Result<Journal, String> {
        if !valid_run_id(run_id) {
            return Err(format!("run_id inválido: {run_id}"));
        }
        let dir = state_dir.join("runs").join(run_id);
        // pais são infra (create_dir_all); run dir é exclusivo (SEC-007) — retomada = AlreadyExists ok
        std::fs::create_dir_all(state_dir.join("runs")).map_err(|e| format!("journal dir: {e}"))?;
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("journal dir: {e}")),
        }
        let path = dir.join("journal.jsonl");
        // seq continua de onde a run parou (resume)
        let mut next = 1u64;
        if let Ok(txt) = std::fs::read_to_string(&path) {
            if let Some(last) = txt.lines().filter(|l| !l.is_empty()).last() {
                if let Ok(r) = serde_json::from_str::<JournalRecord>(last) {
                    next = r.seq + 1;
                }
            }
        }
        // 1ª escrita do run: create_new exclusivo (SEC-007); depois append (SEC-004 O_NOFOLLOW)
        let file = match open_write_nofollow(&path, true, true, false, true) {
            Ok(f) => f,
            Err(e) => {
                if e.contains("Already exists") || e.contains("File exists") {
                    open_write_nofollow(&path, false, false, false, true)?
                } else {
                    return Err(e);
                }
            }
        };
        Ok(Journal { file, next_seq: next })
    }

    /// append + fsync (sync_all) — WAL (§23.2): "start" ANTES do efeito, "end" depois.
    pub fn append(&mut self, rec: &JournalRecord) -> Result<(), String> {
        let line = serde_json::to_string(rec).map_err(|e| format!("journal ser: {e}"))?;
        self.file
            .write_all(line.as_bytes())
            .and_then(|_| self.file.write_all(b"\n"))
            .and_then(|_| self.file.flush())
            .and_then(|_| self.file.sync_all())
            .map_err(|e| format!("journal fsync: {e}"))
    }
}

// ===== Checkpoint ({step, seq, idents, spill-refs} — CONTRACTS 15) =====
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub step: usize,
    pub seq: u64,
    pub idents: BTreeMap<String, Value>,
    pub spill: Vec<String>,
}

fn cp_path(state_dir: &Path, run_id: &str) -> PathBuf {
    state_dir.join("runs").join(run_id).join("checkpoint.json")
}

/// fsync antes de iniciar o passo N+1 (v0: grava apos concluir passo N).
/// SEC-007: create_new na 1ª escrita; SEC-004: O_NOFOLLOW sempre.
pub fn write_checkpoint(state_dir: &Path, run_id: &str, cp: &Checkpoint) -> Result<(), String> {
    if !valid_run_id(run_id) {
        return Err(format!("run_id inválido: {run_id}"));
    }
    let path = cp_path(state_dir, run_id);
    let json = serde_json::to_string(cp).map_err(|e| format!("checkpoint ser: {e}"))?;
    // 1ª escrita exclusiva; retomada: truncate normal
    let mut f = match open_write_nofollow(&path, false, true, false, false) {
        Ok(f) => f,
        Err(e) => {
            if e.contains("Already exists") || e.contains("File exists") {
                open_write_nofollow(&path, false, false, true, false)?
            } else {
                return Err(e);
            }
        }
    };
    f.write_all(json.as_bytes())
        .and_then(|_| f.flush())
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("checkpoint fsync: {e}"))
}

pub fn read_checkpoint(state_dir: &Path, run_id: &str) -> Option<Checkpoint> {
    if !valid_run_id(run_id) {
        return None;
    }
    let path = cp_path(state_dir, run_id);
    let txt = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&txt).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_vetores_nist() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // >64 bytes (multi-bloco)
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn args_hash_prefixo() {
        let h = args_hash("exec", "exec:/bin/true", &Value::Null);
        assert!(h.starts_with("sha256:"));
        assert_eq!(h.len(), 7 + 64);
        // deterministico
        assert_eq!(h, args_hash("exec", "exec:/bin/true", &Value::Null));
    }
}
