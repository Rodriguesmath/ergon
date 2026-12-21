//! FRONT (impl-front): lexer — SPEC §2 (notas léxicas) + CONTRACTS 6.
//! Regra única de quoting (aspas duplas); escapes fechados: \" \\ \$;
//! `$ident` interpola em qualquer lugar (`\$` = `$` literal);
//! `->` só é bind quando cercado de espaço; `#` comenta até EOL fora de aspas;
//! `@` sigil de guard (token-start; mid-word é conteúdo); `|` liga modo-path
//! no token seguinte. Strings: 1 linha (multiline não existe).
//! PT-BR telegráfico.

use crate::types::{ErrJson, PathSeg};

/// erro de parse — blocked_effect fixo (SPEC §6; parse nunca executou nada)
pub fn perr(line: usize, expected: &str, got: &str, fix: &str) -> ErrJson {
    ErrJson {
        line,
        rule: "parse".into(),
        expected: expected.into(),
        got: trunc(got),
        blocked_effect: "all (script nunca executou)".into(),
        fix_hint: fix.into(),
    }
}

/// trunca got para payload enxuto
pub fn trunc(s: &str) -> String {
    if s.chars().count() > 40 {
        let t: String = s.chars().take(40).collect();
        format!("{t}…")
    } else {
        s.to_string()
    }
}

// ===== caps anti-DoS (sec-audit SEC-008; CONTRACTS §23.3) =====
/// script ≤ 1 MB (bytes)
pub const MAX_SCRIPT: usize = 1_048_576;
/// linha ≤ 64 KB (65536 chars)
pub const MAX_LINE: usize = 65_536;

/// palavras reservadas — NÃO podem ser IDENT (SPEC §2)
pub const RESERVED: &[&str] = &[
    "exec", "read", "write", "http", "assert", "parallel", "return", "effects", "lang",
    "budget", "retry", "when", "json", "replace", "with", "length", "not", "contains", "like",
];

pub fn is_reserved(w: &str) -> bool {
    RESERVED.contains(&w)
}

fn ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}
fn ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// chars que SEMPRE fecham um bareword (SPEC §2: caracteres sintáticos)
fn word_break(c: char) -> bool {
    matches!(c, '"' | '[' | ']' | '{' | '}' | '|' | '#' | '<' | '>' | '=' | ',') || c.is_whitespace()
}

// ===== partes de string com interpolação =====
#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Lit(String),
    Var(String),
}

// ===== tokens =====
#[derive(Debug, Clone, PartialEq)]
pub enum TokKind {
    /// bareword livre (cru): reservadas, paths, flags, URLs, globs…
    Word(String),
    /// ident puro não reservado: [A-Za-z_][A-Za-z0-9_]* (válido p/ bind/branch/chave)
    Ident(String),
    /// INT | FLOAT (texto cru preservado — argv reproduz o literal escrito)
    Num { raw: String, is_float: bool },
    /// INT + s|m|h → ms (CONTRACTS 7)
    Dur { raw: String, ms: u64 },
    /// "…" com escapes \\" \\\\ \\$ e $interp
    Str(Vec<StrPart>),
    /// $ident + path colado (.a [0] [])
    Var { name: String, path: Vec<PathSeg> },
    /// path após `|` (modo path)
    Path(Vec<PathSeg>),
    /// ponto sozinho após `|` — v0.2: parse JSON explícito (Pipe::Json)
    Dot,
    Arrow, // -> (cercado de espaço)
    Colon, At, Comma, Pipe,
    LBracket, RBracket, LBrace, RBrace,
    Eq, PlusEq, EqEq, NotEq, Lt, Le, Gt, Ge,
    Nl,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tok {
    pub kind: TokKind,
    pub line: usize,
}

/// representação textual de um token p/ campo `got` do ErrJson (SPEC §6)
pub fn got(k: &TokKind) -> String {
    match k {
        TokKind::Word(w) | TokKind::Ident(w) => format!("\"{w}\""),
        TokKind::Num { raw, .. } | TokKind::Dur { raw, .. } => raw.clone(),
        TokKind::Str(_) => "\"…\"".into(),
        TokKind::Var { name, .. } => format!("${name}"),
        TokKind::Path(_) => "path".into(),
        TokKind::Dot => ".".into(),
        TokKind::Arrow => "->".into(),
        TokKind::Colon => ":".into(),
        TokKind::At => "@".into(),
        TokKind::Comma => ",".into(),
        TokKind::Pipe => "|".into(),
        TokKind::LBracket => "[".into(),
        TokKind::RBracket => "]".into(),
        TokKind::LBrace => "{".into(),
        TokKind::RBrace => "}".into(),
        TokKind::Eq => "=".into(),
        TokKind::PlusEq => "+=".into(),
        TokKind::EqEq => "==".into(),
        TokKind::NotEq => "!=".into(),
        TokKind::Lt => "<".into(),
        TokKind::Le => "<=".into(),
        TokKind::Gt => ">".into(),
        TokKind::Ge => ">=".into(),
        TokKind::Nl => "fim de linha".into(),
    }
}

/// classifica um bareword cru em token
fn classify(w: &str) -> TokKind {
    if is_reserved(w) {
        return TokKind::Word(w.to_string());
    }
    if w.chars().next().map(ident_start).unwrap_or(false) && w.chars().all(ident_char) {
        return TokKind::Ident(w.to_string());
    }
    if !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()) {
        return TokKind::Num { raw: w.to_string(), is_float: false };
    }
    if let Some((a, b)) = w.split_once('.') {
        if !a.is_empty()
            && !b.is_empty()
            && a.chars().all(|c| c.is_ascii_digit())
            && b.chars().all(|c| c.is_ascii_digit())
        {
            return TokKind::Num { raw: w.to_string(), is_float: true };
        }
    }
    if let Some(u) = w.chars().last() {
        if matches!(u, 's' | 'm' | 'h') {
            let d = &w[..w.len() - u.len_utf8()];
            if !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()) {
                let n: u64 = d.parse().unwrap_or(u64::MAX);
                let ms = match u {
                    's' => n.saturating_mul(1_000),
                    'm' => n.saturating_mul(60_000),
                    _ => n.saturating_mul(3_600_000),
                };
                return TokKind::Dur { raw: w.to_string(), ms };
            }
        }
    }
    TokKind::Word(w.to_string())
}

struct Lx {
    cs: Vec<char>,
    i: usize,
    line: usize,
    path_mode: bool,
    line_start: usize,
}

/// tokeniza o script; 1º erro léxico aborta (SPEC §6).
/// Caps de entrada (SEC-008): script > 1 MB ou linha > 64 KB → rule parse
/// com a medida no `got`; aborta ANTES de materializar trabalho pesado.
pub fn lex(src: &str) -> Result<Vec<Tok>, ErrJson> {
    if src.len() > MAX_SCRIPT {
        return Err(perr(1, "script ≤ 1 MB (1048576 bytes)", &format!("{} bytes", src.len()), "divida o script (1 linha = 1 efeito; return grande vai pro spill)"));
    }
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut lx = Lx { cs: src.chars().collect(), i: 0, line: 1, path_mode: false, line_start: 0 };
    let mut out: Vec<Tok> = Vec::new();
    while lx.i < lx.cs.len() {
        let c = lx.cs[lx.i];
        if c == '\n' {
            lx.close_line()?;
            out.push(Tok { kind: TokKind::Nl, line: lx.line });
            lx.i += 1;
            lx.line += 1;
            lx.line_start = lx.i;
            continue;
        }
        if c == '#' {
            // comentário até EOL (fora de aspas — aspas tratam '#' como literal)
            while lx.i < lx.cs.len() && lx.cs[lx.i] != '\n' {
                lx.i += 1;
            }
            continue;
        }
        if c != '\n' && c.is_whitespace() {
            lx.i += 1;
            continue;
        }
        let pm = lx.path_mode;
        lx.path_mode = false;
        let t = match c {
            '"' => lx.str_scan()?,
            '$' => lx.var_scan()?,
            // modo path (após `|`): `.a` = path; `.` sozinho = JSON explícito (v0.2)
            '.' if pm => {
                if matches!(lx.peek(1), Some(c) if ident_start(c)) {
                    lx.path_scan()?
                } else {
                    lx.i += 1;
                    Tok { kind: TokKind::Dot, line: lx.line }
                }
            }
            '[' if pm => lx.path_scan()?,
            _ => lx.any_tok()?,
        };
        if matches!(t.kind, TokKind::Pipe) {
            lx.path_mode = true; // próximo token: modo path
        }
        out.push(t);
    }
    // última linha (sem \n final)
    lx.close_line()?;
    Ok(out)
}

impl Lx {
    /// linha ≤ 64 KB (SEC-008): aborta com a medida no `got`
    fn close_line(&mut self) -> Result<(), ErrJson> {
        let llen = self.i - self.line_start;
        if llen > MAX_LINE {
            return Err(perr(self.line, "linha ≤ 64 KB (65536 chars)", &format!("{llen} chars"), "quebre a linha (1 linha = 1 efeito)"));
        }
        Ok(())
    }

    fn peek(&self, k: usize) -> Option<char> {
        self.cs.get(self.i + k).copied()
    }

    /// scan de bareword + classificação
    fn word_scan(&mut self) -> Tok {
        let line = self.line;
        let mut buf = String::new();
        while self.i < self.cs.len() {
            let c = self.cs[self.i];
            if word_break(c) {
                break;
            }
            if c == ':' {
                // ':' é conteúdo se o próximo for conteúdo; senão é Colon
                match self.peek(1) {
                    Some(n) if !word_break(n) => {
                        buf.push(':');
                        self.i += 1;
                        continue;
                    }
                    _ => break,
                }
            }
            if c == '-' && self.peek(1) == Some('>') {
                // `->` colido no meio da palavra é conteúdo (fronteira §D7/C07)
                buf.push('-');
                buf.push('>');
                self.i += 2;
                continue;
            }
            if c == '\\' {
                // escapes fechados: \" \\ \$ ; nada mais é escape
                match self.peek(1) {
                    Some('"') | Some('\\') | Some('$') => {
                        buf.push(self.peek(1).unwrap_or('\\'));
                        self.i += 2;
                        continue;
                    }
                    _ => {
                        buf.push('\\');
                        self.i += 1;
                        continue;
                    }
                }
            }
            buf.push(c);
            self.i += 1;
        }
        Tok { kind: classify(&buf), line }
    }

    /// dispatcher de token no início (após ws)
    fn any_tok(&mut self) -> Result<Tok, ErrJson> {
        let c = self.cs[self.i];
        let line = self.line;
        let prev_ws = self.i == 0 || self.cs[self.i - 1].is_whitespace();
        // `->` só é bind cercado de espaço (§D7/C07)
        let arrow =
            c == '-' && prev_ws && self.peek(1) == Some('>');
        if arrow {
            let after_ok = match self.peek(2) {
                None => true,
                Some(n) => n.is_whitespace(),
            };
            if after_ok {
                self.i += 2;
                return Ok(Tok { kind: TokKind::Arrow, line });
            }
        }
        match c {
            '-' => Ok(self.word_scan()),
            '=' => {
                self.i += 1;
                if self.peek(0) == Some('=') {
                    self.i += 1;
                    Ok(Tok { kind: TokKind::EqEq, line })
                } else {
                    Ok(Tok { kind: TokKind::Eq, line })
                }
            }
            '+' if self.peek(1) == Some('=') => {
                self.i += 2;
                Ok(Tok { kind: TokKind::PlusEq, line })
            }
            '+' => Ok(self.word_scan()),
            '!' if self.peek(1) == Some('=') => {
                self.i += 2;
                Ok(Tok { kind: TokKind::NotEq, line })
            }
            '!' => Ok(self.word_scan()),
            '<' => {
                self.i += 1;
                if self.peek(0) == Some('=') {
                    self.i += 1;
                    Ok(Tok { kind: TokKind::Le, line })
                } else {
                    Ok(Tok { kind: TokKind::Lt, line })
                }
            }
            '>' => {
                self.i += 1;
                if self.peek(0) == Some('=') {
                    self.i += 1;
                    Ok(Tok { kind: TokKind::Ge, line })
                } else {
                    Ok(Tok { kind: TokKind::Gt, line })
                }
            }
            '[' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::LBracket, line })
            }
            ']' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::RBracket, line })
            }
            '{' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::LBrace, line })
            }
            '}' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::RBrace, line })
            }
            '|' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::Pipe, line })
            }
            '@' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::At, line })
            }
            ',' => {
                self.i += 1;
                Ok(Tok { kind: TokKind::Comma, line })
            }
            ':' => {
                if matches!(self.peek(1), Some(n) if !word_break(n)) {
                    Ok(self.word_scan()) // ":conteúdo" colado
                } else {
                    self.i += 1;
                    Ok(Tok { kind: TokKind::Colon, line })
                }
            }
            _ => Ok(self.word_scan()),
        }
    }

    /// consome ident
    fn ident(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek(0) {
            if ident_char(c) {
                s.push(c);
                self.i += 1;
            } else {
                break;
            }
        }
        s
    }

    /// path colado: (.ident | [INT] | [])+ — pode ser vazio (p/ $var)
    fn path_segs(&mut self) -> Result<Vec<PathSeg>, ErrJson> {
        let mut segs: Vec<PathSeg> = Vec::new();
        loop {
            match self.peek(0) {
                Some('.') if matches!(self.peek(1), Some(c) if ident_start(c)) => {
                    self.i += 1;
                    segs.push(PathSeg::Key(self.ident()));
                }
                Some('[') => {
                    self.i += 1;
                    if self.peek(0) == Some(']') {
                        self.i += 1;
                        segs.push(PathSeg::Wild);
                        continue;
                    }
                    let mut d = String::new();
                    while matches!(self.peek(0), Some(c) if c.is_ascii_digit()) {
                        d.push(self.peek(0).unwrap_or('0'));
                        self.i += 1;
                    }
                    if d.is_empty() || self.peek(0) != Some(']') {
                        return Err(perr(
                            self.line,
                            "[INT] ou []",
                            "path inválido",
                            "ex.: $v.a[0] ou $v[]",
                        ));
                    }
                    self.i += 1; // ']'
                    segs.push(PathSeg::Index(d.parse::<usize>().unwrap_or(usize::MAX)));
                }
                _ => break,
            }
        }
        Ok(segs)
    }

    /// $ident + path colado
    fn var_scan(&mut self) -> Result<Tok, ErrJson> {
        let line = self.line;
        self.i += 1; // '$'
        match self.peek(0) {
            Some(c) if ident_start(c) => {}
            Some(c) => {
                return Err(perr(line, "$ident", &format!("'{c}'"), "use \\$ para $ literal"))
            }
            None => return Err(perr(line, "$ident", "$ no fim", "use \\$ para $ literal")),
        }
        let name = self.ident();
        let path = self.path_segs()?;
        Ok(Tok { kind: TokKind::Var { name, path }, line })
    }

    /// modo path (após `|`): exige ≥1 segmento
    fn path_scan(&mut self) -> Result<Tok, ErrJson> {
        let line = self.line;
        let segs = self.path_segs()?;
        if segs.is_empty() {
            return Err(perr(
                line,
                "path (.a.b) ou length",
                "| sem caminho",
                "ex.: | .package.version ou | length",
            ));
        }
        Ok(Tok { kind: TokKind::Path(segs), line })
    }

    /// "…" — escapes \" \\ \$; $ident interpola; 1 linha
    fn str_scan(&mut self) -> Result<Tok, ErrJson> {
        let line = self.line;
        self.i += 1; // '"'
        let mut parts: Vec<StrPart> = Vec::new();
        let mut cur = String::new();
        loop {
            match self.peek(0) {
                None => {
                    return Err(perr(line, "\" de fechamento", "fim do arquivo", "feche a string"))
                }
                Some('\n') => {
                    return Err(perr(line, "\" de fechamento", "fim de linha", "string é de 1 linha; feche as aspas"))
                }
                Some('"') => {
                    self.i += 1;
                    break;
                }
                Some('\\') => match self.peek(1) {
                    Some('"') | Some('\\') | Some('$') => {
                        cur.push(self.peek(1).unwrap_or('\\'));
                        self.i += 2;
                    }
                    _ => {
                        // nada mais é escape: '\' literal
                        cur.push('\\');
                        self.i += 1;
                    }
                },
                Some('$') => match self.peek(1) {
                    Some(c) if ident_start(c) => {
                        if !cur.is_empty() {
                            parts.push(StrPart::Lit(std::mem::take(&mut cur)));
                        }
                        self.i += 1; // '$'
                        parts.push(StrPart::Var(self.ident()));
                    }
                    _ => {
                        return Err(perr(line, "$ident", "$ sem ident", "use \\$ para $ literal"))
                    }
                },
                Some(c) => {
                    cur.push(c);
                    self.i += 1;
                }
            }
        }
        if !cur.is_empty() {
            parts.push(StrPart::Lit(cur));
        }
        Ok(Tok { kind: TokKind::Str(parts), line })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<TokKind> {
        lex(s).unwrap().into_iter().map(|t| t.kind).collect()
    }
    fn err(s: &str) -> ErrJson {
        lex(s).unwrap_err()
    }

    #[test]
    fn arrow_cercado_vs_colido() {
        // bind: cercado de espaço
        assert_eq!(
            kinds("a -> b"),
            vec![TokKind::Ident("a".into()), TokKind::Arrow, TokKind::Ident("b".into())]
        );
        // colido = conteúdo (fronteira §D7/C07)
        assert_eq!(kinds("a->b"), vec![TokKind::Word("a->b".into())]);
        assert_eq!(
            kinds("a-> b"),
            vec![TokKind::Word("a->".into()), TokKind::Ident("b".into())]
        );
        assert_eq!(
            kinds("x ->y"),
            vec![TokKind::Ident("x".into()), TokKind::Word("->y".into())]
        );
        // flag -x não é arrow
        assert_eq!(kinds("--release"), vec![TokKind::Word("--release".into())]);
    }

    #[test]
    fn escapes_fechados() {
        assert_eq!(
            kinds(r#""a\"b""#),
            vec![TokKind::Str(vec![StrPart::Lit("a\"b".into())])]
        );
        assert_eq!(
            kinds(r#""\\""#),
            vec![TokKind::Str(vec![StrPart::Lit("\\".into())])]
        );
        assert_eq!(
            kinds(r#""\$5""#),
            vec![TokKind::Str(vec![StrPart::Lit("$5".into())])]
        );
        // \n NÃO é escape: '\' + 'n' literais
        assert_eq!(
            kinds(r#""a\nb""#),
            vec![TokKind::Str(vec![StrPart::Lit("a\\nb".into())])]
        );
        // \$ fora de aspas
        assert_eq!(kinds(r"\$v"), vec![TokKind::Word("$v".into())]);
    }

    #[test]
    fn interpolacao() {
        assert_eq!(
            kinds("\"$v\""),
            vec![TokKind::Str(vec![StrPart::Var("v".into())])]
        );
        assert_eq!(
            kinds("\"a $v b\""),
            vec![TokKind::Str(vec![
                StrPart::Lit("a ".into()),
                StrPart::Var("v".into()),
                StrPart::Lit(" b".into())
            ])]
        );
        // $ sem ident = erro
        assert_eq!(err("\"preço $ 5\"").rule, "parse");
        assert_eq!(err("$ 5").expected, "$ident");
    }

    #[test]
    fn var_com_path() {
        assert_eq!(
            kinds("$rs.unit.code"),
            vec![TokKind::Var {
                name: "rs".into(),
                path: vec![PathSeg::Key("unit".into()), PathSeg::Key("code".into())]
            }]
        );
        assert_eq!(
            kinds("$deps[0]"),
            vec![TokKind::Var { name: "deps".into(), path: vec![PathSeg::Index(0)] }]
        );
        assert_eq!(
            kinds("$xs[]"),
            vec![TokKind::Var { name: "xs".into(), path: vec![PathSeg::Wild] }]
        );
        assert_eq!(err("$1x").expected, "$ident");
    }

    #[test]
    fn dur_num_classify() {
        assert_eq!(kinds("90s"), vec![TokKind::Dur { raw: "90s".into(), ms: 90_000 }]);
        assert_eq!(kinds("2m"), vec![TokKind::Dur { raw: "2m".into(), ms: 120_000 }]);
        assert_eq!(kinds("1h"), vec![TokKind::Dur { raw: "1h".into(), ms: 3_600_000 }]);
        assert_eq!(kinds("90sec"), vec![TokKind::Word("90sec".into())]);
        assert_eq!(
            kinds("42"),
            vec![TokKind::Num { raw: "42".into(), is_float: false }]
        );
        assert_eq!(
            kinds("0.5"),
            vec![TokKind::Num { raw: "0.5".into(), is_float: true }]
        );
        assert_eq!(kinds("1.2.3"), vec![TokKind::Word("1.2.3".into())]);
        // negativo não é número: bareword (dialeto fechado, sem literais negativos)
        assert_eq!(kinds("-1"), vec![TokKind::Word("-1".into())]);
    }

    #[test]
    fn colon_regra() {
        // ':' + espaço = separador
        assert_eq!(
            kinds("lang: 1"),
            vec![
                TokKind::Word("lang".into()),
                TokKind::Colon,
                TokKind::Num { raw: "1".into(), is_float: false }
            ]
        );
        // ':' colado = conteúdo (grants, URLs com porta)
        assert_eq!(kinds("exec:cargo*"), vec![TokKind::Word("exec:cargo*".into())]);
        assert_eq!(
            kinds("127.0.0.1:8123/x"),
            vec![TokKind::Word("127.0.0.1:8123/x".into())]
        );
        assert_eq!(
            kinds("http://x"),
            vec![TokKind::Word("http://x".into())]
        );
    }

    #[test]
    fn comentario_e_sigil() {
        assert_eq!(
            kinds("exec a # resto da linha"),
            vec![TokKind::Word("exec".into()), TokKind::Ident("a".into())]
        );
        assert_eq!(kinds("# só comentário\n"), vec![TokKind::Nl]);
        // # dentro de aspas é literal
        assert_eq!(
            kinds("\"a#b\""),
            vec![TokKind::Str(vec![StrPart::Lit("a#b".into())])]
        );
        // @ token-start = sigil; mid-word = conteúdo
        assert_eq!(
            kinds("@retry"),
            vec![TokKind::At, TokKind::Word("retry".into())]
        );
        assert_eq!(kinds("a@b"), vec![TokKind::Word("a@b".into())]);
    }

    #[test]
    fn pipe_path_mode() {
        assert_eq!(
            kinds("| .package.version"),
            vec![
                TokKind::Pipe,
                TokKind::Path(vec![PathSeg::Key("package".into()), PathSeg::Key("version".into())])
            ]
        );
        assert_eq!(
            kinds("| .a[0][]"),
            vec![
                TokKind::Pipe,
                TokKind::Path(vec![
                    PathSeg::Key("a".into()),
                    PathSeg::Index(0),
                    PathSeg::Wild
                ])
            ]
        );
        assert_eq!(
            kinds("| length"),
            vec![TokKind::Pipe, TokKind::Word("length".into())]
        );
        // pipe sem path: lexer emite [Pipe, Nl]; o erro é do parser
        assert_eq!(kinds("| \n"), vec![TokKind::Pipe, TokKind::Nl]);
        // v0.2: ponto sozinho = JSON explícito (Dot); encadeável
        assert_eq!(kinds("| ."), vec![TokKind::Pipe, TokKind::Dot]);
        assert_eq!(
            kinds("| . | length"),
            vec![TokKind::Pipe, TokKind::Dot, TokKind::Pipe, TokKind::Word("length".into())]
        );
        assert_eq!(
            kinds("| .a | . | length"),
            vec![
                TokKind::Pipe,
                TokKind::Path(vec![PathSeg::Key("a".into())]),
                TokKind::Pipe,
                TokKind::Dot,
                TokKind::Pipe,
                TokKind::Word("length".into())
            ]
        );
        // ponto seguido de ident = path (não Dot)
        assert!(matches!(kinds("| .x")[1], TokKind::Path(_)));
    }

    #[test]
    fn strings_nao_multiline() {
        assert_eq!(err("\"abc").expected, "\" de fechamento");
        assert_eq!(err("\"ab\nc\"").fix_hint, "string é de 1 linha; feche as aspas");
    }

    #[test]
    fn linhas_1_based() {
        // Nl pertence à linha que ele termina
        let ts = lex("a\nb\nc").unwrap();
        assert_eq!(ts.iter().map(|t| t.line).collect::<Vec<_>>(), vec![1, 1, 2, 2, 3]);
    }

    #[test]
    fn reserved_vs_ident() {
        assert_eq!(kinds("exec"), vec![TokKind::Word("exec".into())]);
        assert_eq!(kinds("e2e"), vec![TokKind::Ident("e2e".into())]);
        assert_eq!(kinds("true"), vec![TokKind::Ident("true".into())]);
        assert_eq!(kinds("cargo"), vec![TokKind::Ident("cargo".into())]);
        assert_eq!(kinds("Cargo.toml"), vec![TokKind::Word("Cargo.toml".into())]);
        assert_eq!(kinds("not"), vec![TokKind::Word("not".into())]);
    }

    #[test]
    fn caps_anti_dos_sec008() {
        // script > 1 MB: medida no got, aborta antes de materializar
        let e = lex(&"x".repeat(MAX_SCRIPT + 1)).unwrap_err();
        assert_eq!(e.rule, "parse");
        assert_eq!(e.line, 1);
        assert!(e.got.contains(&format!("{}", MAX_SCRIPT + 1)), "got={}", e.got);
        assert!(e.got.contains("bytes"));
        // linha > 64 KB
        let e = lex(&format!("exec {}", "x".repeat(MAX_LINE))).unwrap_err();
        assert!(e.expected.contains("64 KB"));
        assert!(e.got.contains(&format!("{} chars", MAX_LINE + 5)));
        // linha exatamente no limite: ok
        assert!(lex(&format!("exec {}", "x".repeat(MAX_LINE - 5))).is_ok());
    }

    #[test]
    fn operadores() {
        assert_eq!(
            kinds("== != < <= > >= = +="),
            vec![
                TokKind::EqEq,
                TokKind::NotEq,
                TokKind::Lt,
                TokKind::Le,
                TokKind::Gt,
                TokKind::Ge,
                TokKind::Eq,
                TokKind::PlusEq
            ]
        );
        // colado a var: parseia como operador
        assert_eq!(
            kinds("$x==1"),
            vec![
                TokKind::Var { name: "x".into(), path: vec![] },
                TokKind::EqEq,
                TokKind::Num { raw: "1".into(), is_float: false }
            ]
        );
        // mid-word ! + são conteúdo
        assert_eq!(kinds("a!b"), vec![TokKind::Word("a!b".into())]);
        assert_eq!(kinds("a+b"), vec![TokKind::Word("a+b".into())]);
    }
}
