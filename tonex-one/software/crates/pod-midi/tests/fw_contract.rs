//! Cross-language C <-> Rust protocol contract test between the firmware headers
//! (`fw/{controller_proto.h,param_sysex.h,midi_map.h,fx.h,cold.h,qspi_ro.h,dyneq.h,dyneq_presets.h,link_fw.ld}`)
//! and `pod-midi`.
//!
//! Uses a pure-Rust C header constant extractor so it runs identically on Windows, macOS, and
//! Linux without requiring a C compiler on PATH.

use pod_midi::map::{Control, Target, ANY_CHANNEL};
use pod_midi::tonex::{self, PedalErrorCode};
use pod_midi::tonex_extras;
use pod_midi::tonex_flash::{
    COLD_MAX_LEN, COLD_OFFSET, FW_MAX_LEN, FW_SLOT_OFFSET, FW_SLOT_SIZE,
};
use pod_midi::tonex_models::{CAT_AMP, CAT_CAB};
use pod_midi::tonex_out;
use pod_midi::tonex_proto;
use pod_midi::tonex_tempo::{PEDAL_ACT_BEAT_ONE, PEDAL_ACT_TAP_TEMPO};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Paired firmware tree (`OPENRIG_FW_DIR`, sibling `firmware*`, or legacy `nam-a2*`).
/// Fails loudly when `OPENRIG_FW_REQ=1` and the firmware directory is missing.
fn find_fw_dir() -> Option<PathBuf> {
    let app = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fw = std::env::var_os("OPENRIG_FW_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let name = app
                .canonicalize()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
            let mut candidates: Vec<PathBuf> = Vec::new();
            if let Some(ref n) = name {
                candidates.push(app.join("..").join(n.replacen("software", "firmware", 1)));
            }
            candidates.push(app.join("../firmware"));
            if let Some(ref n) = name {
                candidates.push(app.join("..").join(n.replacen("software", "nam-a2", 1)));
            }
            candidates.push(app.join("../nam-a2"));
            candidates
                .into_iter()
                .find(|p| p.join("fw").is_dir())
                .unwrap_or_else(|| app.join("../firmware"))
        });
    if fw.join("fw").is_dir() {
        Some(fw)
    } else if std::env::var_os("OPENRIG_FW_REQ").is_some_and(|v| v == "1") {
        panic!(
            "OPENRIG_FW_REQ=1 but firmware directory not found at {}",
            fw.display()
        );
    } else {
        eprintln!(
            "skipping fw_contract: firmware directory not found at {} (set OPENRIG_FW_REQ=1 to require)",
            fw.display()
        );
        None
    }
}

/// Strips `//` and `/* ... */` comments while preserving `"..."` string literals.
fn strip_c_comments(src: &str) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    while i < n {
        if b[i] == b'"' {
            let start = i;
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    i += 2;
                } else if b[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            out.push_str(&src[start..i]);
        } else if i + 1 < n && b[i] == b'/' && b[i + 1] == b'/' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < n && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                if b[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(n);
            out.push(' ');
        } else {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Evaluates ToneX One preprocessor `#ifdef` / `#ifndef` / `#else` / `#endif` branches
/// (treating `TONEX_PEDAL_IK129` as undefined) and joins `\` line continuations.
fn preprocess_c(src: &str) -> Vec<String> {
    let no_comments = strip_c_comments(src).replace("\r\n", "\n");
    let mut joined = Vec::new();
    let mut cur = String::new();
    for line in no_comments.lines() {
        let trimmed_end = line.trim_end();
        if let Some(prefix) = trimmed_end.strip_suffix('\\') {
            cur.push_str(prefix);
            cur.push(' ');
        } else {
            cur.push_str(line);
            joined.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        joined.push(cur);
    }

    let mut active_stack: Vec<bool> = Vec::new();
    let mut out = Vec::new();
    for line in joined {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('#') {
            let r = rest.trim();
            if let Some(sym) = r.strip_prefix("ifdef") {
                let sym = sym.trim();
                let parent = active_stack.last().copied().unwrap_or(true);
                active_stack.push(parent && sym != "TONEX_PEDAL_IK129");
                continue;
            }
            if let Some(sym) = r.strip_prefix("ifndef") {
                let sym = sym.trim();
                let parent = active_stack.last().copied().unwrap_or(true);
                // Keep header-guard #ifndef blocks active.
                let is_defined = sym == "TONEX_PEDAL_IK129";
                active_stack.push(parent && !is_defined);
                continue;
            }
            if r.starts_with("if ") || r.starts_with("if(") {
                let parent = active_stack.last().copied().unwrap_or(true);
                active_stack.push(parent);
                continue;
            }
            if r.starts_with("else") {
                if let Some(top) = active_stack.pop() {
                    let parent = active_stack.last().copied().unwrap_or(true);
                    active_stack.push(parent && !top);
                }
                continue;
            }
            if r.starts_with("endif") {
                let _ = active_stack.pop();
                continue;
            }
        }
        if active_stack.iter().all(|&b| b) {
            out.push(line);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Num(i64),
    Ident(String),
    LParen,
    RParen,
    Plus,
    Minus,
    Star,
    Slash,
    Shl,
    Shr,
    BitOr,
    BitAnd,
    BitXor,
    Tilde,
}

fn tokenize_expr(s: &str) -> Result<Vec<Tok>, String> {
    let b = s.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    let mut toks = Vec::new();
    while i < n {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b[i].is_ascii_digit() {
            let start = i;
            if i + 2 <= n && b[i] == b'0' && (b[i + 1] == b'x' || b[i + 1] == b'X') {
                i += 2;
                while i < n && (b[i].is_ascii_hexdigit() || b[i] == b'_') {
                    i += 1;
                }
                let digits = &s[start + 2..i];
                let val = i64::from_str_radix(digits, 16)
                    .map_err(|e| format!("bad hex '{digits}': {e}"))?;
                while i < n && matches!(b[i], b'u' | b'U' | b'l' | b'L') {
                    i += 1;
                }
                toks.push(Tok::Num(val));
            } else {
                while i < n && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i < n && b[i] == b'.' {
                    return Err(format!("float literal in integer expr: {s}"));
                }
                let digits = &s[start..i];
                let val: i64 = digits
                    .parse()
                    .map_err(|e| format!("bad dec '{digits}': {e}"))?;
                while i < n && matches!(b[i], b'u' | b'U' | b'l' | b'L') {
                    i += 1;
                }
                toks.push(Tok::Num(val));
            }
            continue;
        }
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            toks.push(Tok::Ident(s[start..i].to_string()));
            continue;
        }
        if i + 1 < n && b[i] == b'<' && b[i + 1] == b'<' {
            toks.push(Tok::Shl);
            i += 2;
        } else if i + 1 < n && b[i] == b'>' && b[i + 1] == b'>' {
            toks.push(Tok::Shr);
            i += 2;
        } else {
            let t = match b[i] {
                b'(' => Tok::LParen,
                b')' => Tok::RParen,
                b'+' => Tok::Plus,
                b'-' => Tok::Minus,
                b'*' => Tok::Star,
                b'/' => Tok::Slash,
                b'|' => Tok::BitOr,
                b'&' => Tok::BitAnd,
                b'^' => Tok::BitXor,
                b'~' => Tok::Tilde,
                c => return Err(format!("unexpected char '{}' in '{s}'", c as char)),
            };
            toks.push(t);
            i += 1;
        }
    }
    Ok(toks)
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    env: &'a BTreeMap<String, i64>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn parse_bitor(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_bitxor()?;
        while matches!(self.peek(), Some(Tok::BitOr)) {
            self.pos += 1;
            lhs |= self.parse_bitxor()?;
        }
        Ok(lhs)
    }

    fn parse_bitxor(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_bitand()?;
        while matches!(self.peek(), Some(Tok::BitXor)) {
            self.pos += 1;
            lhs ^= self.parse_bitand()?;
        }
        Ok(lhs)
    }

    fn parse_bitand(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_shift()?;
        while matches!(self.peek(), Some(Tok::BitAnd)) {
            self.pos += 1;
            lhs &= self.parse_shift()?;
        }
        Ok(lhs)
    }

    fn parse_shift(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_add()?;
        loop {
            match self.peek() {
                Some(Tok::Shl) => {
                    self.pos += 1;
                    lhs <<= self.parse_add()?;
                }
                Some(Tok::Shr) => {
                    self.pos += 1;
                    lhs >>= self.parse_add()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_add(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_mul()?;
        loop {
            match self.peek() {
                Some(Tok::Plus) => {
                    self.pos += 1;
                    lhs += self.parse_mul()?;
                }
                Some(Tok::Minus) => {
                    self.pos += 1;
                    lhs -= self.parse_mul()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<i64, String> {
        let mut lhs = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Tok::Star) => {
                    self.pos += 1;
                    lhs *= self.parse_unary()?;
                }
                Some(Tok::Slash) => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    if rhs == 0 {
                        return Err("division by zero".into());
                    }
                    lhs /= rhs;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<i64, String> {
        // Handle C integer casts like `(uint8_t)(expr)` or `(int)expr`.
        if matches!(self.peek(), Some(Tok::LParen)) {
            if let Some(Tok::Ident(ty)) = self.toks.get(self.pos + 1) {
                if matches!(self.toks.get(self.pos + 2), Some(Tok::RParen))
                    && matches!(
                        ty.as_str(),
                        "uint8_t" | "uint16_t" | "uint32_t" | "int8_t" | "int16_t" | "int32_t" | "int"
                    )
                {
                    let ty = ty.clone();
                    self.pos += 3;
                    let v = self.parse_unary()?;
                    return Ok(match ty.as_str() {
                        "uint8_t" => (v as u8) as i64,
                        "uint16_t" => (v as u16) as i64,
                        "uint32_t" => (v as u32) as i64,
                        _ => v,
                    });
                }
            }
        }
        match self.peek() {
            Some(Tok::Plus) => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(Tok::Minus) => {
                self.pos += 1;
                Ok(-self.parse_unary()?)
            }
            Some(Tok::Tilde) => {
                self.pos += 1;
                Ok(!self.parse_unary()?)
            }
            _ => self.parse_atom(),
        }
    }

    fn parse_atom(&mut self) -> Result<i64, String> {
        match self.peek().cloned() {
            Some(Tok::Num(v)) => {
                self.pos += 1;
                Ok(v)
            }
            Some(Tok::Ident(id)) => {
                self.pos += 1;
                self.env
                    .get(&id)
                    .copied()
                    .ok_or_else(|| format!("unknown identifier '{id}'"))
            }
            Some(Tok::LParen) => {
                self.pos += 1;
                let v = self.parse_bitor()?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return Err("missing ')'".into());
                }
                self.pos += 1;
                Ok(v)
            }
            other => Err(format!("unexpected token {other:?}")),
        }
    }
}

fn eval_c_expr(expr: &str, env: &BTreeMap<String, i64>) -> Result<i64, String> {
    let toks = tokenize_expr(expr)?;
    let mut p = Parser {
        toks: &toks,
        pos: 0,
        env,
    };
    let val = p.parse_bitor()?;
    if p.pos != toks.len() {
        return Err(format!("trailing tokens in '{expr}'"));
    }
    Ok(val)
}

fn parse_headers(fw_dir: &Path, files: &[&str]) -> BTreeMap<String, i64> {
    let mut env = BTreeMap::new();
    for file in files {
        let path = fw_dir.join("fw").join(file);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        let lines = preprocess_c(&src);
        let mut in_enum = false;
        let mut enum_buf = String::new();
        for line in lines {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(rest) = t.strip_prefix("#define") {
                let rest = rest.trim_start();
                let mut split = rest.splitn(2, char::is_whitespace);
                let name = split.next().unwrap_or("").trim();
                let rhs = split.next().unwrap_or("").trim();
                if name.is_empty() || name.contains('(') || rhs.is_empty() {
                    continue;
                }
                if let Ok(v) = eval_c_expr(rhs, &env) {
                    env.insert(name.to_string(), v);
                }
                continue;
            }
            if !in_enum && (t.starts_with("enum {") || t.starts_with("enum{") || t == "enum") {
                in_enum = true;
                enum_buf.clear();
            }
            if in_enum {
                enum_buf.push(' ');
                enum_buf.push_str(t);
                if t.contains('}') {
                    in_enum = false;
                    if let (Some(open), Some(close)) = (enum_buf.find('{'), enum_buf.rfind('}')) {
                        let body = &enum_buf[open + 1..close];
                        let mut next_val = 0i64;
                        for item in body.split(',') {
                            let item = item.trim();
                            if item.is_empty() {
                                continue;
                            }
                            if let Some((name, rhs)) = item.split_once('=') {
                                let name = name.trim();
                                let rhs = rhs.trim();
                                let v = eval_c_expr(rhs, &env).unwrap_or_else(|e| {
                                    panic!("enum {name} = {rhs} in {file}: {e}")
                                });
                                env.insert(name.to_string(), v);
                                next_val = v + 1;
                            } else {
                                env.insert(item.to_string(), next_val);
                                next_val += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    env
}

fn c_u8(env: &BTreeMap<String, i64>, k: &str) -> u8 {
    let v = *env.get(k).unwrap_or_else(|| panic!("missing C constant {k}"));
    u8::try_from(v).unwrap_or_else(|_| panic!("{k} = {v} out of u8 range"))
}

fn c_u16(env: &BTreeMap<String, i64>, k: &str) -> u16 {
    let v = *env.get(k).unwrap_or_else(|| panic!("missing C constant {k}"));
    u16::try_from(v).unwrap_or_else(|_| panic!("{k} = {v} out of u16 range"))
}

fn c_usize(env: &BTreeMap<String, i64>, k: &str) -> usize {
    let v = *env.get(k).unwrap_or_else(|| panic!("missing C constant {k}"));
    usize::try_from(v).unwrap_or_else(|_| panic!("{k} = {v} out of usize range"))
}

/// The app offers the Twin Echo from the first firmware that has it, never from one still to come.
#[test]
fn the_twin_echo_is_offered_from_a_firmware_that_exists() {
    let Some(fw) = find_fw_dir() else {
        return;
    };
    let env = parse_headers(&fw, &["fx.h", "fw_version.h"]);
    let tree = (c_u8(&env, "FW_VERSION_MAJOR"), c_u8(&env, "FW_VERSION_MINOR"), c_u8(&env, "FW_VERSION_PATCH"));
    assert_eq!(c_u8(&env, "FX_MODEL_TWIN_ECHO"), tonex::FX_MODEL_TWIN_ECHO, "this firmware has the type");
    assert!(tonex::TWIN_ECHO_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex::TWIN_ECHO_FW);
    assert_eq!(c_u8(&env, "FXFLT_RINGMOD"), tonex::FXFLT_RINGMOD, "this firmware has Ring Modulator");
    assert!(tonex::RING_MOD_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex::RING_MOD_FW);
    assert_eq!(c_u8(&env, "FXGATE_SOFT"), tonex::FXGATE_SOFT, "this firmware has Soft Gate");
    assert!(tonex::SOFT_GATE_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex::SOFT_GATE_FW);
    assert!(tonex_out::OUT_BAL_MONO_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex_out::OUT_BAL_MONO_FW);
    assert!(tonex::MIDI_MAP_V2_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex::MIDI_MAP_V2_FW);
    assert!(tonex::HARMONY2_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex::HARMONY2_FW);
    assert!(pod_midi::tonex_tempo::FILTER_TEMPO_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", pod_midi::tonex_tempo::FILTER_TEMPO_FW);
    assert!(tonex::PEDAL_FS_TOGGLE_STOMP_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex::PEDAL_FS_TOGGLE_STOMP_FW);
    assert!(tonex_out::OUT_LR_LEVELS_FW <= tree, "the app waits for {:?}, the firmware here is {tree:?}", tonex_out::OUT_LR_LEVELS_FW);
}

#[test]
fn c_headers_and_rust_protocol_constants_match_exactly() {
    let Some(fw) = find_fw_dir() else {
        return;
    };
    let env = parse_headers(
        &fw,
        &[
            "cold.h",
            "qspi_ro.h",
            "fx.h",
            "fx_twin.h",
            "dyneq.h",
            "param_sysex.h",
            "midi_map.h",
            "controller_proto.h",
        ],
    );

    // 1. Public SysEx Controller Protocol v1 (checked separately by direction: 0x50 vs 0x4F!).
    assert_eq!(c_u8(&env, "PROTO_MAJOR"), tonex_proto::PROTO_MAJOR);
    assert_eq!(c_u8(&env, "PROTO_MINOR"), tonex_proto::PROTO_MINOR);
    assert_eq!(c_u8(&env, "PROTO_WIRE_CONTROLLER"), tonex_proto::ROLE_CONTROLLER);
    assert_eq!(c_u8(&env, "PROTO_WIRE_EDITOR"), tonex_proto::ROLE_EDITOR);
    assert_eq!(c_usize(&env, "PROTO_NAME_MAX"), tonex_proto::PRESET_NAME_MAX);
    assert_eq!(c_usize(&env, "PROTO_SLOTS"), tonex::LEGACY_NUM_SLOTS);
    assert_eq!(c_usize(&env, "PROTO_BLOCKS"), tonex::FX_NUM_BLOCKS);
    assert_eq!(c_u8(&env, "PROTO_CAT_AMP"), CAT_AMP);
    assert_eq!(c_u8(&env, "PROTO_CAT_CAB"), CAT_CAB);
    assert_eq!(c_u8(&env, "PROTO_ERR_UNKNOWN"), PedalErrorCode::UnknownCommand.wire());
    assert_eq!(c_u8(&env, "PROTO_ERR_ROLE"), PedalErrorCode::NotAllowed.wire());
    assert_eq!(c_u8(&env, "PROTO_ERR_SHORT"), PedalErrorCode::TooShort.wire());
    assert_eq!(c_u8(&env, "PROTO_ERR_BUSY"), PedalErrorCode::Busy.wire());

    let cmd_pairs: &[(&str, u8)] = &[
        ("PROTO_CMD_PING", tonex_proto::CMD_PING),
        ("PROTO_CMD_LOOPER", tonex_proto::CMD_LOOPER),
        ("PROTO_CMD_SET_PARAM", tonex_proto::CMD_SET_PARAM),
        ("PROTO_CMD_SELECT_PRESET", tonex_proto::CMD_SELECT_PRESET),
        ("PROTO_CMD_HELLO", tonex_proto::CMD_HELLO),
        ("PROTO_CMD_SUBSCRIBE", tonex_proto::CMD_SUBSCRIBE),
        ("PROTO_CMD_PRESETS_GET", tonex_proto::CMD_PRESETS_GET),
        ("PROTO_CMD_PRESET_SET_NAME", tonex_proto::CMD_PRESET_SET_NAME),
        ("PROTO_CMD_BLOCKS_GET", tonex_proto::CMD_BLOCKS_GET),
        ("PROTO_CMD_PARAMS_GET", tonex_proto::CMD_PARAMS_GET),
        ("PROTO_CMD_BLOCK_SET_PARAM", tonex_proto::CMD_BLOCK_SET_PARAM),
        ("PROTO_CMD_BLOCK_SET_ENABLE", tonex_proto::CMD_BLOCK_SET_ENABLE),
        ("PROTO_CMD_CHAIN_GET", tonex_proto::CMD_CHAIN_GET),
        ("PROTO_CMD_PRESETS_PAGE_GET", tonex_proto::CMD_PRESETS_PAGE_GET),
        ("PROTO_CMD_SLOT_EXT", tonex_proto::CMD_SLOT_EXT),
    ];
    let c_cmds: BTreeSet<&str> = env
        .keys()
        .filter(|k| k.starts_with("PROTO_CMD_"))
        .map(String::as_str)
        .collect();
    let mapped_cmds: BTreeSet<&str> = cmd_pairs.iter().map(|&(k, _)| k).collect();
    assert_eq!(c_cmds, mapped_cmds, "PROTO_CMD_* set drifted from Rust tonex_proto::CMD_*");
    let mut seen_cmd_bytes = BTreeSet::new();
    for &(c_name, rust_val) in cmd_pairs {
        let c_val = c_u8(&env, c_name);
        assert_eq!(c_val, rust_val, "{c_name} mismatch");
        assert!(seen_cmd_bytes.insert(rust_val), "duplicate host->pedal command byte 0x{rust_val:02X}");
    }

    let reply_pairs: &[(&str, u8)] = &[
        ("PROTO_MSG_CHAIN", tonex_proto::REPLY_CHAIN),
        ("PROTO_MSG_ERROR", tonex_proto::REPLY_ERROR),
        ("PROTO_MSG_HELLO", tonex_proto::REPLY_HELLO),
        ("PROTO_MSG_PRESETS", tonex_proto::REPLY_PRESETS),
        ("PROTO_MSG_NAME_ACK", tonex_proto::REPLY_PRESET_NAME_ACK),
        ("PROTO_MSG_PRESETS_PAGE", tonex_proto::REPLY_PRESETS_PAGE),
        ("PROTO_MSG_BLOCKS", tonex_proto::REPLY_BLOCKS),
        ("PROTO_MSG_BLOCK", tonex_proto::REPLY_BLOCK),
        ("PROTO_MSG_PARAMS", tonex_proto::REPLY_PARAMS),
    ];
    let c_msgs: BTreeSet<&str> = env
        .keys()
        .filter(|k| k.starts_with("PROTO_MSG_"))
        .map(String::as_str)
        .collect();
    let mapped_msgs: BTreeSet<&str> = reply_pairs.iter().map(|&(k, _)| k).collect();
    assert_eq!(c_msgs, mapped_msgs, "PROTO_MSG_* set drifted from Rust tonex_proto::REPLY_*");
    let mut seen_reply_bytes = BTreeSet::new();
    for &(c_name, rust_val) in reply_pairs {
        let c_val = c_u8(&env, c_name);
        assert_eq!(c_val, rust_val, "{c_name} mismatch");
        assert!(seen_reply_bytes.insert(rust_val), "duplicate pedal->host reply byte 0x{rust_val:02X}");
    }

    let feat_pairs: &[(&str, u16)] = &[
        ("PROTO_FEAT_LOOPER", tonex_proto::FEATURE_LOOPER),
        ("PROTO_FEAT_TUNER", tonex_proto::FEATURE_TUNER_STREAM),
        ("PROTO_FEAT_METERS", tonex_proto::FEATURE_METERS),
        ("PROTO_FEAT_NAMES", tonex_proto::FEATURE_PRESET_NAMES),
        ("PROTO_FEAT_BLOCKS", tonex_proto::FEATURE_BLOCKS),
        ("PROTO_FEAT_CHAIN", tonex_proto::FEATURE_CHAIN),
        ("PROTO_FEAT_SLOTS_150", tonex_proto::FEATURE_SLOTS_150),
        ("PROTO_FEAT_BEAT", tonex_proto::FEATURE_BEAT),
        ("PROTO_FEAT_OUT_PHASE_INV", tonex_proto::FEATURE_OUT_PHASE_INV),
        ("PROTO_FEAT_PEDAL_FS", tonex_proto::FEATURE_PEDAL_FS),
        ("PROTO_FEAT_SCENES", tonex_proto::FEATURE_SCENES),
        ("PROTO_FEAT_OUT_BAL_MONO", tonex_proto::FEATURE_OUT_BAL_MONO),
        ("PROTO_FEAT_MIDI_MAP_V2", tonex_proto::FEATURE_MIDI_MAP_V2),
        ("PROTO_FEAT_USB_DI", tonex_proto::FEATURE_USB_DI),
    ];
    let c_feats: BTreeSet<&str> = env
        .keys()
        .filter(|k| k.starts_with("PROTO_FEAT_"))
        .map(String::as_str)
        .collect();
    let mapped_feats: BTreeSet<&str> = feat_pairs.iter().map(|&(k, _)| k).collect();
    assert_eq!(c_feats, mapped_feats, "PROTO_FEAT_* set drifted from Rust tonex_proto::FEATURE_*");
    let mut seen_feat_bits = BTreeSet::new();
    for &(c_name, rust_val) in feat_pairs {
        let c_val = c_u16(&env, c_name);
        assert_eq!(c_val, rust_val, "{c_name} mismatch");
        assert!(seen_feat_bits.insert(rust_val), "duplicate feature bit 0x{rust_val:04X}");
    }

    // 2. Parameter numbers (param_sysex.h).
    assert_eq!(c_u8(&env, "SYSEX_SET_PARAM"), tonex_proto::CMD_SET_PARAM);
    assert_eq!(c_u8(&env, "SYSEX_SELECT_SLOT"), tonex_proto::CMD_SELECT_PRESET);
    let param_pairs: &[(&str, u8)] = &[
        ("PARAM_GAIN", tonex::CC_GAIN),
        ("PARAM_BASS", tonex::CC_BASS),
        ("PARAM_MID", tonex::CC_MID),
        ("PARAM_TREBLE", tonex::CC_TREBLE),
        ("PARAM_VOLUME", tonex::CC_VOLUME),
        ("PARAM_BYPASS", tonex::CC_BYPASS),
        ("PARAM_ROUTE", tonex::CC_ROUTE),
        ("PARAM_COLOR", tonex::CC_COLOR),
        ("PARAM_USB_REAMP", tonex::CC_USB_REAMP),
        ("PARAM_VOL_FOLLOWS_KNOB", tonex::CC_VOL_FOLLOW),
        ("PARAM_HP_BOOST", tonex::CC_HP_BOOST),
        ("PARAM_INPUT_TRIM", tonex::CC_INPUT_TRIM),
        ("PARAM_STOMP_MODE", tonex::CC_STOMP_MODE),
        ("PARAM_AB_SLOT_A", tonex::CC_AB_SLOT_A),
        ("PARAM_AB_SLOT_B", tonex::CC_AB_SLOT_B),
        ("PARAM_TRAILS", tonex::CC_TRAILS),
        ("PARAM_TUNER", tonex::CC_TUNER),
        ("PARAM_TUNER_HOLD", tonex::CC_TUNER_HOLD),
        ("PARAM_TUNER_MUTE", tonex::CC_TUNER_MUTE),
        ("PARAM_FREEZE", tonex::CC_FREEZE),
        ("PARAM_STOMP_HOLD", tonex::CC_STOMP_HOLD_ACT),
        ("PARAM_PB_FOCUS", tonex::CC_PB_FOCUS),
        ("PARAM_KILL_DRY", tonex::CC_KILL_DRY),
        ("PARAM_OUT_USB", tonex_out::PARAM_OUT_USB),
        ("PARAM_OUT_HP", tonex_out::PARAM_OUT_HP),
        ("PARAM_OUT_USB_OWN", tonex_out::PARAM_OUT_USB_OWN),
        ("PARAM_OUT_HP_OWN", tonex_out::PARAM_OUT_HP_OWN),
        ("PARAM_HP_MIX", tonex_out::PARAM_HP_MIX),
        ("PARAM_OUT_LIM_EN", tonex_out::PARAM_OUT_LIM_EN),
        ("PARAM_OUT_LIM_CEIL", tonex_out::PARAM_OUT_LIM_CEIL),
        ("PARAM_PEDAL_LOCK", tonex::CC_PEDAL_LOCK),
        ("PARAM_KNOB_PICKUP", tonex::CC_KNOB_PICKUP),
        ("PARAM_INPUT_PAD", tonex::CC_INPUT_PAD),
        ("PARAM_OUT_PHASE", tonex_out::PARAM_OUT_PHASE),
        ("PARAM_OUT_BAL_MONO", tonex_out::PARAM_OUT_BAL_MONO),
        ("PARAM_OUT_LR_SPLIT", tonex_out::PARAM_OUT_LR_SPLIT),
        ("PARAM_OUT_LEVEL_L", tonex_out::PARAM_OUT_LEVEL_L),
        ("PARAM_OUT_LEVEL_R", tonex_out::PARAM_OUT_LEVEL_R),
    ];
    let c_params: BTreeSet<&str> = env
        .keys()
        .filter(|k| {
            k.starts_with("PARAM_")
                && !matches!(
                    k.as_str(),
                    "PARAM_FIRST" | "PARAM_LAST" | "PARAM_REPORT_LEN"
                )
        })
        .map(String::as_str)
        .collect();
    let mapped_params: BTreeSet<&str> = param_pairs.iter().map(|&(k, _)| k).collect();
    assert_eq!(c_params, mapped_params, "PARAM_* set drifted");
    let mut seen_params = BTreeSet::new();
    for &(c_name, rust_val) in param_pairs {
        let c_val = c_u8(&env, c_name);
        assert_eq!(c_val, rust_val, "{c_name} mismatch");
        assert!(seen_params.insert(rust_val), "duplicate param id {rust_val}");
    }
    assert_eq!(c_u8(&env, "PROTO_PARAM_FIRST"), c_u8(&env, "PARAM_FIRST"));
    assert_eq!(
        c_u8(&env, "PROTO_PARAM_COUNT"),
        c_u8(&env, "PARAM_LAST") - c_u8(&env, "PARAM_FIRST") + 1
    );
    assert_eq!(c_u8(&env, "PROTO_PARAM_COUNT") as usize, param_pairs.len());

    // 3. FX block/category/lane/tone constants (fx.h).
    for (c_name, rust_val) in [
        ("FX_GATE", tonex::FX_GATE),
        ("FX_COMP", tonex::FX_COMP),
        ("FX_DRIVE", tonex::FX_DRIVE),
        ("FX_NAM1", tonex::FX_NAM1),
        ("FX_NAM2", tonex::FX_NAM2),
        ("FX_EQ", tonex::FX_EQ),
        ("FX_MOD", tonex::FX_MOD),
        ("FX_DELAY", tonex::FX_DELAY),
        ("FX_REVERB", tonex::FX_REVERB),
        ("FX_PITCH", tonex::FX_PITCH),
        ("FX_FILTER", tonex::FX_FILTER),
        ("FX_MOD2", tonex::FX_MOD2),
        ("FX_CAB1", tonex::FX_CAB1),
        ("FX_CAB2", tonex::FX_CAB2),
        ("FX_NUM_BLOCKS", tonex::FX_NUM_BLOCKS),
    ] {
        assert_eq!(c_usize(&env, c_name), rust_val, "{c_name} mismatch");
    }
    for (c_name, rust_val) in [
        ("FXCAT_GATE", tonex::FXCAT_GATE),
        ("FXCAT_COMP", tonex::FXCAT_COMP),
        ("FXCAT_DRIVE", tonex::FXCAT_DRIVE),
        ("FXCAT_EQ", tonex::FXCAT_EQ),
        ("FXCAT_FILTER", tonex::FXCAT_FILTER),
        ("FXFLT_RINGMOD", tonex::FXFLT_RINGMOD),
        ("FXCAT_MOD", tonex::FXCAT_MOD),
        ("FXMOD_MODERN_STEREO", tonex::FXMOD_MODERN_STEREO),
        ("FXMOD_CLASSIC_STEREO", tonex::FXMOD_CLASSIC_STEREO),
        ("FXMOD_STEREO_EXPANDER", tonex::FXMOD_STEREO_EXPANDER),
        ("FXCAT_MOD2", tonex::FXCAT_MOD2),
        ("FXMOD2_SLICER", tonex::FXMOD2_SLICER),
        ("FXCAT_PITCH", tonex::FXCAT_PITCH),
        ("FXCAT_DELAY", tonex::FXCAT_DELAY),
        ("FXCAT_REVERB", tonex::FXCAT_REVERB),
        ("FXCAT_ACOUSTIC", tonex::FXCAT_ACOUSTIC),
        ("FXCAT_FREEZE", tonex::FXCAT_FREEZE),
        ("FXFRZ_AUTO_SWELL", tonex::FXFRZ_AUTO_SWELL),
        ("FXFRZ_GRABBER", tonex::FXFRZ_GRABBER),
        ("FXCAT_DRIVE2", tonex::FXCAT_DRIVE2),
        ("FXDRV2_BITCRUSH", tonex::FXDRV2_BITCRUSH),
        ("FXDRV2_TAPE", tonex::FXDRV2_TAPE),
        ("FXDRV2_SAG", tonex::FXDRV2_SAG),
        ("FXCAT_FEEDBACK", tonex::FXCAT_FEEDBACK),
        ("FXCAT_EXT", tonex::FXCAT_EXT),
        ("FXEXT_DYNEQ", tonex::FXEXT_DYNEQ),
        ("FXEXT_AW_GALACTIC", tonex::FXEXT_AW_GALACTIC),
        ("FXEXT_AW_CYBERCITY", tonex::FXEXT_AW_CYBERCITY),
        ("FXEXT_LOFI_DELAY", tonex::FXEXT_LOFI_DELAY),
        ("FXEXT_LOFI_REVERB", tonex::FXEXT_LOFI_REVERB),
        ("FXEXT_RESONATOR", tonex::FXEXT_RESONATOR),
        ("FXEXT_FB_LOOPER", tonex::FXEXT_FB_LOOPER),
        ("FXEXT_DOUBLER", tonex::FXEXT_DOUBLER),
        ("FX_MODEL_DYNEQ", tonex::FX_MODEL_DYNEQ),
        ("FXDLY_TWIN", tonex::DELAY_TWIN),
        ("FX_MODEL_TWIN_ECHO", tonex::FX_MODEL_TWIN_ECHO),
        ("FXGATE_SOFT", tonex::FXGATE_SOFT),
        ("TWIN_RATE_DEFAULT", tonex::TWIN_RATE_DEFAULT),
        ("TWIN_SAT_DEFAULT", tonex::TWIN_SAT_DEFAULT),
        ("TWIN_SPACINGS", openrig_fx::dsp::twin::SPACINGS.len() as u8),
        ("LANE_PRE", tonex::LANE_PRE),
        ("LANE_A", tonex::LANE_A),
        ("LANE_B", tonex::LANE_B),
        ("LANE_POST", tonex::LANE_POST),
        ("FX_TONE_FLAG_KILL_DRY", tonex::FX_TONE_FLAG_KILL_DRY),
        ("FX_TONE_FLAG_GATE_SC", tonex::FX_TONE_FLAG_GATE_SC),
        ("FX_TONE_EQ_LO_SLOPE_SH", tonex::FX_TONE_EQ_LO_SLOPE_SH),
        ("FX_TONE_EQ_HI_SLOPE_SH", tonex::FX_TONE_EQ_HI_SLOPE_SH),
        ("FX_TONE_FLAG_COMP_NO_HISS", tonex::FX_TONE_FLAG_COMP_NO_HISS),
        ("DLY_KILL_DRY_INHERIT", tonex::DLY_KILL_DRY_INHERIT),
        ("DLY_KILL_DRY_OFF", tonex::DLY_KILL_DRY_OFF),
        ("DLY_KILL_DRY_ON", tonex::DLY_KILL_DRY_ON),
    ] {
        assert_eq!(c_u8(&env, c_name), rust_val, "{c_name} mismatch");
    }

    // 4. MIDI map actions and flags (midi_map.h).
    assert_eq!(c_usize(&env, "MIDI_MAP_MAX"), tonex::PEDAL_MIDI_MAP_MAX);
    assert_eq!(c_usize(&env, "MIDI_MAP_V2_MAX"), tonex::PEDAL_MIDI_MAP_V2_MAX);
    assert_eq!(c_u8(&env, "MM_ARG1_BY_VALUE"), tonex::PEDAL_MAP_BY_VALUE);
    assert_eq!(c_u8(&env, "MM_ARG1_PRESS_SHIFT"), tonex::PEDAL_MAP_PRESS_SHIFT);
    assert_eq!(c_u8(&env, "MM_ARG1_PRESS_MASK"), tonex::PEDAL_MAP_PRESS_MASK);
    assert_eq!(c_u8(&env, "MM_ARG1_BLOCK_SHIFT"), tonex::PEDAL_MAP_BLOCK_SHIFT);
    assert_eq!(
        c_u8(&env, "MM_CHANNEL_ANY"),
        tonex::pedal_control(Control::Cc {
            channel: ANY_CHANNEL,
            cc: 0
        })
        .1
    );
    assert_eq!(
        c_u8(&env, "MM_TYPE_NOTE"),
        tonex::pedal_control(Control::Note { channel: 0, note: 0 }).0
    );
    assert_eq!(
        c_u8(&env, "MM_TYPE_CC"),
        tonex::pedal_control(Control::Cc { channel: 0, cc: 0 }).0
    );
    assert_eq!(
        c_u8(&env, "MM_TYPE_PC"),
        tonex::pedal_control(Control::Pc {
            channel: 0,
            program: 0
        })
        .0
    );
    assert_eq!(
        c_u8(&env, "MM_TYPE_MMC"),
        tonex::pedal_control(Control::Mmc { cmd: 2 }).0
    );

    let act_checks: &[(&str, Option<u8>)] = &[
        ("MM_ACT_SELECT_SLOT", tonex::pedal_map_entry(&Target::TonexPreset { slot: 0 }).map(|e| e.0)),
        ("MM_ACT_TOGGLE_BYPASS", tonex::pedal_map_entry(&Target::TonexBypass).map(|e| e.0)),
        ("MM_ACT_TOGGLE_TUNER", tonex::pedal_map_entry(&Target::TonexTuner).map(|e| e.0)),
        ("MM_ACT_TOGGLE_TRAILS", tonex::pedal_map_entry(&Target::TonexTrails).map(|e| e.0)),
        ("MM_ACT_TOGGLE_FX", tonex::pedal_map_entry(&Target::TonexToggleBlock { block: 0 }).map(|e| e.0)),
        ("MM_ACT_SET_FX_PARAM", tonex::pedal_map_entry(&Target::TonexFxParam { block: 0, pidx: 0 }).map(|e| e.0)),
        ("MM_ACT_SET_KNOB_CC", tonex::pedal_map_entry(&Target::TonexParam { cc: 14 }).map(|e| e.0)),
        ("MM_ACT_SET_STOMP", tonex::pedal_map_entry(&Target::TonexStompMode { mode: 0 }).map(|e| e.0)),
        ("MM_ACT_NEXT_SLOT", tonex::pedal_map_entry(&Target::TonexNextPreset).map(|e| e.0)),
        ("MM_ACT_PREV_SLOT", tonex::pedal_map_entry(&Target::TonexPreviousPreset).map(|e| e.0)),
        ("MM_ACT_SAVE_SLOT", tonex::pedal_map_entry(&Target::TonexSave).map(|e| e.0)),
        ("MM_ACT_SET_SPLIT_BLEND", tonex::pedal_map_entry(&Target::TonexSplitBlend).map(|e| e.0)),
        ("MM_ACT_TOGGLE_SPLIT", tonex::pedal_map_entry(&Target::TonexSplitToggle).map(|e| e.0)),
        ("MM_ACT_FREEZE_TRIGGER", tonex::pedal_map_entry(&Target::TonexFreezeTrigger).map(|e| e.0)),
        ("MM_ACT_TOGGLE_KILL_DRY", tonex::pedal_map_entry(&Target::TonexDelayKillDry).map(|e| e.0)),
        ("MM_ACT_LOOPER_TAP", tonex::pedal_map_entry(&Target::TonexLoopTap { index: 0 }).map(|e| e.0)),
        ("MM_ACT_LOOPER_STOP", tonex::pedal_map_entry(&Target::TonexLoopStop { index: 0 }).map(|e| e.0)),
        ("MM_ACT_LOOPER_CLEAR", tonex::pedal_map_entry(&Target::TonexLoopClear { index: 0 }).map(|e| e.0)),
        ("MM_ACT_LOOPER_LEVEL", tonex::pedal_map_entry(&Target::TonexLoopLevel { index: 0 }).map(|e| e.0)),
        ("MM_ACT_TOGGLE_AUTOSAVE", tonex::pedal_map_entry(&Target::TonexAutosave).map(|e| e.0)),
        ("MM_ACT_LOOPER_TONE", tonex::pedal_map_entry(&Target::TonexLoopTone { index: 0, band: 0 }).map(|e| e.0)),
        ("MM_ACT_LOOPER_REVERSE", tonex::pedal_map_entry(&Target::TonexLoopReverse { index: 0 }).map(|e| e.0)),
        ("MM_ACT_LOOPER_HALF", tonex::pedal_map_entry(&Target::TonexLoopHalf { index: 0 }).map(|e| e.0)),
        ("MM_ACT_TAP_TEMPO", Some(PEDAL_ACT_TAP_TEMPO)),
        ("MM_ACT_SET_BLOCK_TYPE", Some(tonex::PEDAL_ACT_SET_BLOCK_TYPE)),
        ("MM_ACT_TOGGLE_KNOB_LOCK", Some(tonex::PEDAL_ACT_KNOB_LOCK)),
        ("MM_ACT_BEAT_ONE", tonex::pedal_map_entry(&Target::TonexBeatOne).map(|e| e.0)),
        ("MM_ACT_SET_FX_EXTRA", tonex::pedal_map_entry(&Target::TonexFxExtra { block: 0, idx: 0 }).map(|e| e.0)),
        ("MM_ACT_TOGGLE_OUT_PHASE", tonex::pedal_map_entry(&Target::TonexOutPhase).map(|e| e.0)),
        ("MM_ACT_SELECT_SCENE", tonex::pedal_map_entry(&Target::TonexScene { scene: 0 }).map(|e| e.0)),
        ("MM_ACT_NEXT_SCENE", tonex::pedal_map_entry(&Target::TonexNextScene).map(|e| e.0)),
        ("MM_ACT_PREV_SCENE", tonex::pedal_map_entry(&Target::TonexPrevScene).map(|e| e.0)),
        ("MM_ACT_SELECT_SLOT_SCENE", tonex::pedal_map_entry(&Target::TonexSlotScene { slot: 0, scene: 0 }).map(|e| e.0)),
        ("MM_ACT_NEXT_BANK", tonex::pedal_map_entry(&Target::TonexNextBank).map(|e| e.0)),
        ("MM_ACT_PREV_BANK", tonex::pedal_map_entry(&Target::TonexPreviousBank).map(|e| e.0)),
        ("MM_ACT_SELECT_BANK", tonex::pedal_map_entry(&Target::TonexBank { bank: 0 }).map(|e| e.0)),
    ];
    let c_acts: BTreeSet<&str> = env
        .keys()
        .filter(|k| k.starts_with("MM_ACT_"))
        .map(String::as_str)
        .collect();
    let mapped_acts: BTreeSet<&str> = act_checks.iter().map(|&(k, _)| k).collect();
    assert_eq!(c_acts, mapped_acts, "MM_ACT_* set drifted");
    assert_eq!(
        tonex::pedal_map_entry(&Target::TonexBeatOne).map(|e| e.0),
        Some(PEDAL_ACT_BEAT_ONE),
        "Target::TonexBeatOne action ID drifted from PEDAL_ACT_BEAT_ONE"
    );
    // What MM_ACT_SET_FX_EXTRA's arg1 means
    let extras: BTreeMap<&str, u8> = [
        ("MM_EX_OUTPUT_LEVEL", tonex_extras::EXTRA_OUTPUT_LEVEL),
        ("MM_EX_LOW_CUT", tonex_extras::EXTRA_LOW_CUT),
        ("MM_EX_HIGH_CUT", tonex_extras::EXTRA_HIGH_CUT),
        ("MM_EX_DUCKING", tonex_extras::EXTRA_DUCKING),
        ("MM_EX_MOTION", tonex_extras::EXTRA_MOTION),
        ("MM_EX_INTERVAL", tonex_extras::EXTRA_INTERVAL),
    ]
    .into();
    let c_extras: BTreeMap<&str, u8> =
        env.keys().filter(|k| k.starts_with("MM_EX_")).map(|k| (k.as_str(), c_u8(&env, k))).collect();
    assert_eq!(c_extras, extras, "MM_EX_* drifted from tonex_extras::EXTRA_*");
    let mut seen_acts = BTreeSet::new();
    for &(c_name, rust_opt) in act_checks {
        let c_val = c_u8(&env, c_name);
        assert_eq!(Some(c_val), rust_opt, "{c_name} mismatch");
        assert!(seen_acts.insert(c_val), "duplicate MM_ACT_* id {c_val}");
    }

    // 5. Flash / Cold limits (cold.h, qspi_ro.h, link_fw.ld).
    assert_eq!(c_usize(&env, "COLD_FLASH_OFFSET"), COLD_OFFSET);
    assert_eq!(c_usize(&env, "COLD_FLASH_MAX"), COLD_MAX_LEN);
    assert_eq!(env.get("COLD_PRELOAD_FLAG_ADDR").copied(), Some(0x2027_C020));
    assert_eq!(env.get("COLD_STAGING_ADDR").copied(), Some(0x2024_2000));
    assert_eq!(
        env.get("COLD_STAGING_MAX").copied(),
        Some(0x2027_C020 - 0x2024_2000)
    );
    if let Some(&slots) = env.get("DSP_NUM_SLOTS") {
        assert_eq!(slots as usize, tonex::MAX_NUM_SLOTS);
    }
    assert_eq!(env.get("QSPI_OPENRIG_MAGIC_OFF").copied(), Some(0x0000_2080));
    assert_eq!(env.get("QSPI_OPENRIG_MAGIC").copied(), Some(0x4742_524F));
    assert_eq!(env.get("QSPI_PERSIST_HDR_OFF").copied(), Some(0x0010_0000));
    assert_eq!(env.get("QSPI_PERSIST_POOL_OFF").copied(), Some(0x0011_0000));
    assert_eq!(env.get("QSPI_PERSIST_POOL_LEN").copied(), Some(0x0003_4000));

    let link_ld = std::fs::read_to_string(fw.join("fw/link_fw.ld"))
        .expect("reading fw/link_fw.ld");
    let ocram_line = link_ld
        .lines()
        .find(|l| l.trim_start().starts_with("OCRAM"))
        .expect("OCRAM line in fw/link_fw.ld");
    let len_str = ocram_line
        .split("LENGTH")
        .nth(1)
        .and_then(|s| s.split('=').nth(1))
        .and_then(|s| s.split_whitespace().next())
        .expect("OCRAM LENGTH in fw/link_fw.ld");
    let ocram_len = eval_c_expr(len_str, &env).expect("eval OCRAM LENGTH") as usize;
    assert_eq!(ocram_len, FW_SLOT_SIZE, "link_fw.ld OCRAM LENGTH != FW_SLOT_SIZE");
    assert!(
        link_ld.contains(".text.boot 0x20220040"),
        "link_fw.ld .text.boot origin expected at 0x20220040 (64B IVT gap)"
    );
    assert_eq!(FW_MAX_LEN, FW_SLOT_SIZE - 0x40);
    assert_eq!(FW_SLOT_OFFSET, 0x3000);

    // 6. Dynamic EQ starter presets (fw/dyneq_presets.h vs DYNEQ_STARTER_PRESETS).
    assert_eq!(c_usize(&env, "DYNEQ_BANDS"), tonex::DYNEQ_BANDS);
    assert_eq!(c_u8(&env, "DYNEQ_BAND_ON"), tonex::DYNEQ_BAND_ON);
    assert_eq!(c_u8(&env, "DYNEQ_KNEE_SH"), tonex::DYNEQ_KNEE_SH);

    let dyneq_hdr = std::fs::read_to_string(fw.join("fw/dyneq_presets.h"))
        .expect("reading fw/dyneq_presets.h");
    let parsed_presets = parse_dyneq_presets(&dyneq_hdr, &env);
    assert_eq!(
        parsed_presets.len(),
        tonex::DYNEQ_STARTER_PRESETS.len(),
        "DYNEQ_STARTER_PRESETS count mismatch"
    );
    for (idx, ((c_name, c_macros, c_bands), (r_name, r_macros, r_cfg))) in parsed_presets
        .iter()
        .zip(tonex::DYNEQ_STARTER_PRESETS.iter())
        .enumerate()
    {
        assert_eq!(c_name, r_name, "dyneq preset {idx} name mismatch");
        assert_eq!(c_macros, r_macros, "dyneq preset {idx} macros mismatch");
        for (b, (cb, rb)) in c_bands.iter().zip(r_cfg.bands.iter()).enumerate() {
            let r_bytes = [
                rb.freq_cc, rb.q_cc, rb.gain_cc, rb.range_cc, rb.thr_cc, rb.att_cc, rb.rel_cc,
                rb.flags,
            ];
            assert_eq!(cb, &r_bytes, "dyneq preset {idx} band {b} mismatch");
        }
    }

    // 7. Firmware v1.6 contract constants (preset_store.h, fx.h, param_sysex.h / controller_proto.h).
    if fw.join("fw/preset_store.h").is_file() {
        let v16_env = parse_headers(&fw, &["preset_store.h"]);
        assert_eq!(c_u16(&v16_env, "PRESET_V2_FLAG_LOG_MIX"), tonex::PRESET_V2_FLAG_LOG_MIX);
        assert_eq!(c_u16(&v16_env, "PRESET_V2_FLAG_UNITY_DRIVE"), tonex::PRESET_V2_FLAG_UNITY_DRIVE);
        assert_eq!(c_u16(&v16_env, "PRESET_V2_FLAG_MTAP_LOUD"), tonex::PRESET_V2_FLAG_MTAP_LOUD);
    }
    if let Some(&val) = env.get("MTAP_FLAG_LOUD") {
        assert_eq!(val as u8, tonex::MTAP_FLAG_LOUD, "MTAP_FLAG_LOUD mismatch");
    }
    if let Some(&val) = env.get("SYSEX_V16_CMD") {
        assert_eq!(val as u8, tonex::SYSEX_V16_CMD, "SYSEX_V16_CMD mismatch");
    }
    if let Some(&val) = env.get("SYSEX_V16_REP") {
        assert_eq!(val as u8, tonex::SYSEX_V16_REP, "SYSEX_V16_REP mismatch");
    }
    // 8. Firmware v1.4.4 Envelope / Level Trigger contract constants (env_trig.h).
    if fw.join("fw/env_trig.h").is_file() {
        let et_env = parse_headers(&fw, &["env_trig.h"]);
        assert_eq!(c_usize(&et_env, "ENV_TRIG_WIRE_LEN"), tonex::ENV_TRIG_WIRE_LEN);
        assert_eq!(c_u8(&et_env, "ENV_FLAG_ENABLED"), tonex::ENV_FLAG_ENABLED);
        assert_eq!(c_u8(&et_env, "ENV_FLAG_INVERT"), tonex::ENV_FLAG_INVERT);
        assert_eq!(c_u8(&et_env, "ENV_FLAG_LATCH"), tonex::ENV_FLAG_LATCH);
        assert_eq!(c_u8(&et_env, "ENV_FLAG_SRC_POST"), tonex::ENV_FLAG_SRC_POST);
        assert_eq!(c_u8(&et_env, "ENV_TGT_BLOCK_ENABLE"), tonex::ENV_TGT_BLOCK_ENABLE);
        assert_eq!(c_u8(&et_env, "ENV_TGT_BLOCK_PARAM"), tonex::ENV_TGT_BLOCK_PARAM);
        assert_eq!(c_u8(&et_env, "ENV_TGT_SPLIT_BLEND"), tonex::ENV_TGT_SPLIT_BLEND);
    }
    // 9. Firmware v1.4.40 Per-Preset Scenes & Pedal FS Scene actions contract constants.
    if fw.join("fw/scenes.h").is_file() {
        let sc_env = parse_headers(&fw, &["scenes.h", "pedal_fs.h"]);
        assert_eq!(c_usize(&sc_env, "SCENE_MAX_COUNT"), pod_midi::tonex_scenes::SCENE_MAX_COUNT);
        assert_eq!(c_u8(&sc_env, "SCENE_MAGIC"), pod_midi::tonex_scenes::SCENE_MAGIC);
        assert_eq!(c_usize(&sc_env, "SCENE_NAME_LEN"), pod_midi::tonex_scenes::SCENE_NAME_LEN);
        assert_eq!(c_usize(&sc_env, "SCENE_SNAP_BYTES"), pod_midi::tonex_scenes::SCENE_SNAP_BYTES);
        assert_eq!(c_usize(&sc_env, "SCENE_PART_RAW"), pod_midi::tonex_scenes::SCENE_PART_RAW);
        assert_eq!(c_usize(&sc_env, "SCENE_PART_WIRE"), pod_midi::tonex_scenes::SCENE_PART_WIRE);
        assert_eq!(c_u8(&sc_env, "PEDAL_FS_SCENE"), tonex::PEDAL_FS_SCENE);
        assert_eq!(c_u8(&sc_env, "PEDAL_FS_NEXT_SCENE"), tonex::PEDAL_FS_NEXT_SCENE);
        assert_eq!(c_u8(&sc_env, "PEDAL_FS_PREV_SCENE"), tonex::PEDAL_FS_PREV_SCENE);
        assert_eq!(c_u8(&sc_env, "PEDAL_FS_TOGGLE_STOMP_MODE"), tonex::PEDAL_FS_TOGGLE_STOMP_MODE);
        assert_eq!(c_u8(&sc_env, "PEDAL_FS_ACT_MAX"), tonex::PEDAL_FS_ACT_MAX);
    }
    // 10. Firmware v1.4.45 Extended knob targets (dsp.h: Out Level L/R).
    if fw.join("fw/dsp.h").is_file() {
        let dsp_env = parse_headers(&fw, &["dsp.h"]);
        assert_eq!(c_u8(&dsp_env, "KNOB_EXT_OUT_LEVEL_L"), tonex::KNOB_EXT_OUT_LEVEL_L);
        assert_eq!(c_u8(&dsp_env, "KNOB_EXT_OUT_LEVEL_R"), tonex::KNOB_EXT_OUT_LEVEL_R);
        assert_eq!(c_u8(&dsp_env, "KNOB_EXT_COUNT"), tonex::KNOB_EXT_COUNT);
    }
}

fn parse_dyneq_presets(
    src: &str,
    env: &BTreeMap<String, i64>,
) -> Vec<(String, [u8; 3], [[u8; 8]; 4])> {
    let clean = strip_c_comments(src);
    let start = clean
        .find("g_dyneq_presets")
        .expect("g_dyneq_presets in dyneq_presets.h");
    let eq = clean[start..].find('=').expect("= in g_dyneq_presets") + start;
    let body_start = clean[eq..].find('{').expect("{ in g_dyneq_presets") + eq + 1;
    let body_end = clean[body_start..].rfind('}').expect("} in g_dyneq_presets") + body_start;
    let body = &clean[body_start..body_end];

    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;
    let magic_expected = c_u8(env, "DYNEQ_MAGIC");
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut depth = 1usize;
            let entry_start = i + 1;
            i += 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'{' {
                    depth += 1;
                } else if bytes[i] == b'}' {
                    depth -= 1;
                }
                i += 1;
            }
            let entry = &body[entry_start..i - 1];
            let q1 = entry.find('"').expect("preset name start quote");
            let q2 = entry[q1 + 1..].find('"').expect("preset name end quote") + q1 + 1;
            let name = entry[q1 + 1..q2].to_string();

            let rest = &entry[q2 + 1..];
            let cfg_open = rest.find('{').expect("dyneq_cfg_t '{'");
            let macros: Vec<u8> = rest[..cfg_open]
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| eval_c_expr(s, env).expect("macro byte") as u8)
                .collect();
            assert_eq!(macros.len(), 3, "expected 3 macro bytes for {name}");

            let cfg_inner_start = cfg_open + 1;
            let bands_open = rest[cfg_inner_start..]
                .find('{')
                .expect("bands array '{'")
                + cfg_inner_start;
            let cfg_prefix: Vec<u8> = rest[cfg_inner_start..bands_open]
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| eval_c_expr(s, env).expect("cfg prefix byte") as u8)
                .collect();
            assert_eq!(cfg_prefix, [magic_expected, 0], "bad dyneq magic/reserved for {name}");

            let bands_end = rest[bands_open + 1..].rfind('}').expect("bands end") + bands_open + 1;
            let bands_str = &rest[bands_open + 1..bands_end];
            let mut bands = [[0u8; 8]; 4];
            let mut bidx = 0usize;
            for chunk in bands_str.split('{').skip(1) {
                let end = chunk.find('}').expect("band '}'");
                let nums: Vec<u8> = chunk[..end]
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| eval_c_expr(s, env).expect("band byte") as u8)
                    .collect();
                if nums.is_empty() {
                    continue;
                }
                assert_eq!(nums.len(), 8, "expected 8 bytes per band in {name}");
                bands[bidx].copy_from_slice(&nums);
                bidx += 1;
            }
            assert_eq!(bidx, 4, "expected 4 bands in {name}");
            out.push((name, [macros[0], macros[1], macros[2]], bands));
        } else {
            i += 1;
        }
    }
    out
}
