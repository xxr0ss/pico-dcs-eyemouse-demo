//! Built-in local DCS World aircraft scanner & cockpit switch extractor.
//!
//! Discovers installed DCS World roots across:
//!   - Standalone Stable & OpenBeta (`HKCU\Software\Eagle Dynamics\*`, Uninstall registry)
//!   - Steam Edition (`HKCU\Software\Valve\Steam` + `steamapps\libraryfolders.vdf` + `appmanifest_223750.acf`)
//!   - Saved Games user mods (`Saved Games\DCS*\Mods\aircraft`)
//!   - Optional user-configured custom DCS install directory
//!
//! For each full-fidelity clickable module (modules containing `clickabledata.lua`),
//! parses `entry.lua`, `Views.lua`, `clickabledata.lua`, and the cockpit `.EDM` v10
//! scene graph (reconstructing 3ds Max `AffineParts` transforms at draw arg = 0) and
//! writes standard `dcs-cockpit-controls/1` JSON files into `<project_root>/cockpits/`.

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey,
    RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
};

// =============================================================================
// Public Scan Report
// =============================================================================

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub dcs_roots: Vec<PathBuf>,
    pub extracted: Vec<(String, usize)>, // (unit_type, control_count)
    pub skipped_non_clickable: Vec<String>,
    pub errors: Vec<(String, String)>, // (module_name, reason)
}

impl ScanReport {
    pub fn summary_zh(&self) -> String {
        if self.dcs_roots.is_empty() {
            return "未自动找到 DCS 安装目录（可在 config.json 设置 dcs_install_dir）".to_string();
        }
        let ok_list: Vec<String> = self
            .extracted
            .iter()
            .map(|(u, n)| format!("{u}({n})"))
            .collect();
        let mut msg = format!(
            "扫描完成：发现 {} 个 DCS 目录，提取 {} 款全模拟机模",
            self.dcs_roots.len(),
            self.extracted.len()
        );
        if !ok_list.is_empty() {
            msg.push_str(&format!(" [{}]", ok_list.join(", ")));
        }
        if !self.skipped_non_clickable.is_empty() {
            msg.push_str(&format!("，跳过 {} 款非全模拟机模", self.skipped_non_clickable.len()));
        }
        if !self.errors.is_empty() {
            let errs: Vec<String> = self
                .errors
                .iter()
                .map(|(m, e)| format!("{m}: {e}"))
                .collect();
            msg.push_str(&format!("，{} 款未能解析 ({})", self.errors.len(), errs.join("; ")));
        }
        msg
    }
}

// =============================================================================
// Windows Registry & Steam / Standalone / Saved Games Discovery
// =============================================================================

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_read_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut kind: u32 = 0;
        let mut size_bytes: u32 = 0;
        if RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size_bytes,
        ) != 0
            || (kind != REG_SZ && kind != REG_EXPAND_SZ)
            || size_bytes < 2
        {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size_bytes as usize + 1) / 2];
        let rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            buf.as_mut_ptr() as *mut u8,
            &mut size_bytes,
        );
        RegCloseKey(hkey);
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let raw = String::from_utf16_lossy(&buf[..end]);
        Some(expand_env_vars(&raw))
    }
}

fn reg_enum_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let sub_w = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let mut out = Vec::new();
    unsafe {
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return out;
        }
        let mut idx: u32 = 0;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let rc = RegEnumKeyExW(
                hkey,
                idx,
                buf.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if rc != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            idx += 1;
        }
        RegCloseKey(hkey);
    }
    out
}

fn expand_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    for var in ["USERPROFILE", "LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"] {
        let token = format!("%{var}%");
        if out.to_ascii_lowercase().contains(&token.to_ascii_lowercase()) {
            if let Ok(val) = std::env::var(var) {
                // Case-insensitive replace
                let lower = out.to_ascii_lowercase();
                let t_low = token.to_ascii_lowercase();
                if let Some(pos) = lower.find(&t_low) {
                    out.replace_range(pos..pos + token.len(), &val);
                }
            }
        }
    }
    out
}

fn parse_vdf_values(text: &str, wanted_key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut strings = Vec::new();
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                i += 1;
                let mut s = String::new();
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 1;
                    }
                    s.push(bytes[i] as char);
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                strings.push(s);
            } else {
                i += 1;
            }
        }
        if strings.len() >= 2 && strings[0].eq_ignore_ascii_case(wanted_key) {
            out.push(strings[1].clone());
        }
    }
    out
}

pub fn discover_saved_games_dcs_dirs() -> Vec<PathBuf> {
    let mut base_dirs = Vec::new();
    if let Some(p) = reg_read_string(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders",
        "{4C5C32FF-BB9D-43B0-B5B4-2D72E54EAAA4}",
    ) {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            base_dirs.push(pb);
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let pb = PathBuf::from(profile).join("Saved Games");
        if pb.is_dir() && !base_dirs.iter().any(|d| d.eq_ignore_ascii_case_path(&pb)) {
            base_dirs.push(pb);
        }
    }

    let mut out = Vec::new();
    for base in base_dirs {
        for sub in ["DCS", "DCS.openbeta"] {
            let p = base.join(sub);
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out
}

trait PathEqIgnoreCase {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool;
}

impl PathEqIgnoreCase for Path {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool {
        let a = self.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
        let b = other.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
        a == b
    }
}

/// Discovers all DCS World installation roots (Standalone Stable, Standalone OpenBeta,
/// Steam Edition across all Steam libraries, plus optional custom directory).
pub fn discover_dcs_install_roots(custom_dir: &str) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if !custom_dir.trim().is_empty() {
        candidates.push(PathBuf::from(custom_dir.trim()));
    }

    // 1. Standalone Stable / OpenBeta: HKCU\Software\Eagle Dynamics\* -> Path
    for sub in reg_enum_subkeys(HKEY_CURRENT_USER, "Software\\Eagle Dynamics") {
        let key = format!("Software\\Eagle Dynamics\\{sub}");
        if let Some(p) = reg_read_string(HKEY_CURRENT_USER, &key, "Path") {
            candidates.push(PathBuf::from(p));
        }
    }

    // 2. Uninstall registry fallback (HKLM 64-bit & 32-bit)
    for root_key in [
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ] {
        for sub in reg_enum_subkeys(HKEY_LOCAL_MACHINE, root_key) {
            let full = format!("{root_key}\\{sub}");
            if let Some(name) = reg_read_string(HKEY_LOCAL_MACHINE, &full, "DisplayName") {
                if name.to_ascii_lowercase().contains("dcs world") {
                    if let Some(loc) = reg_read_string(HKEY_LOCAL_MACHINE, &full, "InstallLocation")
                    {
                        candidates.push(PathBuf::from(loc));
                    }
                }
            }
        }
    }

    // 3. Steam Edition: parse libraryfolders.vdf + appmanifest_223750.acf
    let mut steam_roots = Vec::new();
    if let Some(p) = reg_read_string(HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath") {
        steam_roots.push(PathBuf::from(p));
    }
    if let Some(p) = reg_read_string(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\WOW6432Node\\Valve\\Steam",
        "InstallPath",
    ) {
        steam_roots.push(PathBuf::from(p));
    }
    let mut steam_libs: Vec<PathBuf> = Vec::new();
    for sr in steam_roots {
        steam_libs.push(sr.clone());
        let vdf = sr.join("steamapps").join("libraryfolders.vdf");
        if let Ok(txt) = fs::read_to_string(&vdf) {
            for lib in parse_vdf_values(&txt, "path") {
                steam_libs.push(PathBuf::from(lib));
            }
        }
    }
    for lib in steam_libs {
        let sa = lib.join("steamapps");
        let acf = sa.join("appmanifest_223750.acf");
        if let Ok(txt) = fs::read_to_string(&acf) {
            for dir in parse_vdf_values(&txt, "installdir") {
                candidates.push(sa.join("common").join(dir));
            }
        }
        candidates.push(sa.join("common").join("DCSWorld"));
        candidates.push(sa.join("common").join("DCS World"));
    }

    // 4. Common default install paths
    for common in [
        r"C:\Program Files\Eagle Dynamics\DCS World",
        r"C:\Program Files\Eagle Dynamics\DCS World OpenBeta",
        r"C:\Games\Eagle Dynamics\DCS World",
        r"D:\Eagle Dynamics\DCS World",
        r"D:\Games\Eagle Dynamics\DCS World",
        r"C:\Program Files (x86)\Steam\steamapps\common\DCSWorld",
    ] {
        candidates.push(PathBuf::from(common));
    }

    let mut unique: Vec<PathBuf> = Vec::new();
    for c in candidates {
        let mods_aircraft = c.join("Mods").join("aircraft");
        if mods_aircraft.is_dir() && !unique.iter().any(|u| u.eq_ignore_ascii_case_path(&c)) {
            unique.push(c);
        }
    }
    unique
}

// =============================================================================
// Comment-Aware Lua Utilities (`entry.lua`, `Views.lua`, `clickabledata.lua`)
// =============================================================================

/// Strips Lua `--[[ ... ]]` block comments and `-- ...` line comments while
/// preserving `--` inside single-quoted and double-quoted string literals.
fn strip_lua_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = Vec::with_capacity(n);
    let mut i = 0usize;

    while i < n {
        let c = bytes[i];
        if c == b'"' || c == b'\'' {
            let quote = c;
            out.push(c);
            i += 1;
            while i < n {
                let ch = bytes[i];
                out.push(ch);
                i += 1;
                if ch == b'\\' && i < n {
                    out.push(bytes[i]);
                    i += 1;
                } else if ch == quote {
                    break;
                }
            }
            continue;
        }
        if c == b'-' && i + 1 < n && bytes[i + 1] == b'-' {
            i += 2;
            // Check for long bracket block comment --[[ or --[=[
            if i < n && bytes[i] == b'[' {
                let mut eq = 0usize;
                let mut j = i + 1;
                while j < n && bytes[j] == b'=' {
                    eq += 1;
                    j += 1;
                }
                if j < n && bytes[j] == b'[' {
                    i = j + 1;
                    while i < n {
                        if bytes[i] == b']' {
                            let mut k = i + 1;
                            let mut eq2 = 0usize;
                            while k < n && bytes[k] == b'=' {
                                eq2 += 1;
                                k += 1;
                            }
                            if eq2 == eq && k < n && bytes[k] == b']' {
                                i = k + 1;
                                break;
                            }
                        }
                        i += 1;
                    }
                    out.push(b' ');
                    continue;
                }
            }
            while i < n && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_lua_string_at(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= bytes.len() {
        return None;
    }
    let quote = bytes[start];
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut i = start + 1;
    let mut s = String::new();
    while i < bytes.len() {
        let ch = bytes[i];
        i += 1;
        if ch == b'\\' && i < bytes.len() {
            let esc = bytes[i];
            i += 1;
            match esc {
                b'n' => s.push('\n'),
                b't' => s.push('\t'),
                b'r' => s.push('\r'),
                other => s.push(other as char),
            }
        } else if ch == quote {
            return Some((s, i));
        } else {
            s.push(ch as char);
        }
    }
    None
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn read_ident(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= bytes.len() || !(bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    Some((
        String::from_utf8_lossy(&bytes[start..i]).into_owned(),
        i,
    ))
}

fn extract_unit_type_from_entry(entry_path: &Path, fallback: &str) -> String {
    let Ok(raw) = fs::read_to_string(entry_path) else {
        return fallback.to_string();
    };
    let clean = strip_lua_comments(&raw);
    let bytes = clean.as_bytes();

    // Gather simple `local var = 'value'` string variables
    let mut locals: HashMap<String, String> = HashMap::new();
    for line in clean.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("local ") {
            if let Some((k, v)) = rest.split_once('=') {
                let key = k.trim();
                let val_t = v.trim();
                if let Some((s, _)) = read_lua_string_at(val_t.as_bytes(), 0) {
                    if !key.contains(' ') {
                        locals.insert(key.to_string(), s);
                    }
                }
            }
        }
    }

    // Look for make_flyable(<first_arg>, ...) or make_view_settings(<first_arg>, ...)
    for fn_name in ["make_flyable", "make_view_settings"] {
        let mut search_from = 0usize;
        while let Some(rel) = clean[search_from..].find(fn_name) {
            let pos = search_from + rel + fn_name.len();
            search_from = pos;
            let i = skip_ws(bytes, pos);
            if i < bytes.len() && bytes[i] == b'(' {
                let j = skip_ws(bytes, i + 1);
                if let Some((s, _)) = read_lua_string_at(bytes, j) {
                    if !s.is_empty() {
                        return s;
                    }
                } else if let Some((ident, _)) = read_ident(bytes, j) {
                    if let Some(val) = locals.get(&ident) {
                        if !val.is_empty() {
                            return val.clone();
                        }
                    }
                }
            }
        }
    }

    fallback.to_string()
}

fn find_matching_brace(bytes: &[u8], open_pos: usize) -> Option<usize> {
    if open_pos >= bytes.len() || bytes[open_pos] != b'{' {
        return None;
    }
    let mut depth = 0i32;
    let mut i = open_pos;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'"' || c == b'\'' {
            if let Some((_, next)) = read_lua_string_at(bytes, i) {
                i = next;
                continue;
            }
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_lua_number(s: &str, locals: &HashMap<String, f64>) -> Option<f64> {
    let t = s.trim();
    if let Ok(v) = t.parse::<f64>() {
        return Some(v);
    }
    if let Some(rest) = t.strip_prefix('-') {
        if let Some(&v) = locals.get(rest.trim()) {
            return Some(-v);
        }
    }
    locals.get(t).copied()
}

fn parse_vec_from_brace(block: &str, locals: &HashMap<String, f64>, count: usize) -> Option<Vec<f64>> {
    let bytes = block.as_bytes();
    let open = block.find('{')?;
    let close = find_matching_brace(bytes, open)?;
    let inner = &block[open + 1..close];
    let mut vals = Vec::new();
    for part in inner.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some(v) = parse_lua_number(p, locals) {
            vals.push(v);
            if vals.len() == count {
                return Some(vals);
            }
        }
    }
    None
}

fn find_field_brace_block<'a>(block: &'a str, field_name: &str) -> Option<&'a str> {
    let bytes = block.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = block[from..].find(field_name) {
        let pos = from + rel;
        from = pos + field_name.len();
        // Ensure word boundary before field_name
        if pos > 0 && (bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_') {
            continue;
        }
        let after = pos + field_name.len();
        if after < bytes.len() && (bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_') {
            continue;
        }
        let i = skip_ws(bytes, after);
        if i < bytes.len() && bytes[i] == b'=' {
            let j = skip_ws(bytes, i + 1);
            if j < bytes.len() && bytes[j] == b'{' {
                if let Some(close) = find_matching_brace(bytes, j) {
                    return Some(&block[j..=close]);
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize)]
struct ExportLimits {
    x: [f64; 2],
    y: [f64; 2],
    z: [f64; 2],
}

#[derive(Debug, Clone, Serialize)]
struct ExportSeat {
    seat: i32,
    eye_point: [f64; 3],
    cockpit_local_point: [f64; 3],
    head_limits: ExportLimits,
}

#[derive(Debug, Clone, Serialize)]
struct ExportControl {
    name: String,
    hint: String,
    position: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
struct ExportCatalogFile {
    format: String,
    aircraft: String,
    unit_type: String,
    seats: Vec<ExportSeat>,
    controls: Vec<ExportControl>,
}

fn parse_views_lua(views_path: &Path) -> Result<Vec<ExportSeat>, String> {
    let raw = fs::read_to_string(views_path).map_err(|e| format!("读取 Views.lua 失败: {e}"))?;
    let clean = strip_lua_comments(&raw);

    let mut locals: HashMap<String, f64> = HashMap::new();
    for line in clean.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("local ") {
            if let Some((k, v)) = rest.split_once('=') {
                let key = k.trim();
                if !key.contains(' ') {
                    if let Ok(num) = v.trim().parse::<f64>() {
                        locals.insert(key.to_string(), num);
                    }
                }
            }
        }
    }

    let vs_block = find_field_brace_block(&clean, "ViewSettings")
        .ok_or_else(|| "Views.lua 中未找到 ViewSettings".to_string())?;
    let cockpit_block = find_field_brace_block(vs_block, "Cockpit")
        .ok_or_else(|| "Views.lua 中未找到 ViewSettings.Cockpit".to_string())?;

    // Extract top-level seat sub-tables inside Cockpit = { ... }
    let cb = cockpit_block.as_bytes();
    let mut seats = Vec::new();
    let mut i = 1usize; // skip outer '{'
    let end = cb.len().saturating_sub(1);
    let mut auto_seat_idx = 1i32;

    while i < end {
        i = skip_ws(cb, i);
        if i >= end {
            break;
        }
        let mut seat_num = auto_seat_idx;
        if cb[i] == b'[' {
            let mut j = i + 1;
            while j < end && cb[j] != b']' {
                j += 1;
            }
            if let Ok(n) = cockpit_block[i + 1..j].trim().parse::<i32>() {
                seat_num = n;
            }
            i = skip_ws(cb, j + 1);
            if i < end && cb[i] == b'=' {
                i = skip_ws(cb, i + 1);
            }
        }
        if i < end && cb[i] == b'{' {
            if let Some(close) = find_matching_brace(cb, i) {
                let seat_blk = &cockpit_block[i..=close];
                let local_pt = find_field_brace_block(seat_blk, "CockpitLocalPoint")
                    .or_else(|| find_field_brace_block(seat_blk, "CockpitAnchorPoint"))
                    .and_then(|b| parse_vec_from_brace(b, &locals, 3));
                if let Some(clp) = local_pt {
                    let eye = find_field_brace_block(seat_blk, "EyePoint")
                        .and_then(|b| parse_vec_from_brace(b, &locals, 3))
                        .unwrap_or_else(|| vec![0.0, 0.0, 0.0]);
                    let lim_blk = find_field_brace_block(seat_blk, "limits_6DOF");
                    let lx = lim_blk
                        .and_then(|b| find_field_brace_block(b, "x"))
                        .and_then(|b| parse_vec_from_brace(b, &locals, 2))
                        .unwrap_or_else(|| vec![-0.35, 0.55]);
                    let ly = lim_blk
                        .and_then(|b| find_field_brace_block(b, "y"))
                        .and_then(|b| parse_vec_from_brace(b, &locals, 2))
                        .unwrap_or_else(|| vec![-0.35, 0.35]);
                    let lz = lim_blk
                        .and_then(|b| find_field_brace_block(b, "z"))
                        .and_then(|b| parse_vec_from_brace(b, &locals, 2))
                        .unwrap_or_else(|| vec![-0.35, 0.35]);
                    seats.push(ExportSeat {
                        seat: seat_num,
                        eye_point: [eye[0], eye[1], eye[2]],
                        cockpit_local_point: [clp[0], clp[1], clp[2]],
                        head_limits: ExportLimits {
                            x: [lx[0], lx[1]],
                            y: [ly[0], ly[1]],
                            z: [lz[0], lz[1]],
                        },
                    });
                    auto_seat_idx += 1;
                }
                i = close + 1;
                continue;
            }
        }
        i += 1;
    }

    if seats.is_empty() {
        return Err("Views.lua 未解析到 CockpitLocalPoint".to_string());
    }
    Ok(seats)
}

fn parse_clickabledata_recursive(
    file: &Path,
    scripts_root: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    out: &mut HashMap<String, String>,
) {
    if depth > 3 || !visited.insert(file.to_path_buf()) {
        return;
    }
    let Ok(raw) = fs::read_to_string(file) else {
        return;
    };
    let clean = strip_lua_comments(&raw);
    let bytes = clean.as_bytes();

    // 1. Follow simple dofile(... "sub.lua") references in Cockpit/Scripts
    let mut from = 0usize;
    while let Some(rel) = clean[from..].find("dofile") {
        let pos = from + rel + 6;
        from = pos;
        let i = skip_ws(bytes, pos);
        if i < bytes.len() && bytes[i] == b'(' {
            let line_end = clean[i..].find(')').map(|k| i + k).unwrap_or(bytes.len());
            let mut k = i + 1;
            while k < line_end {
                if bytes[k] == b'"' || bytes[k] == b'\'' {
                    if let Some((s, next)) = read_lua_string_at(bytes, k) {
                        if s.to_ascii_lowercase().ends_with(".lua")
                            && !s.to_ascii_lowercase().contains("defs")
                            && !s.to_ascii_lowercase().contains("devices")
                            && !s.to_ascii_lowercase().contains("sounds")
                            && !s.to_ascii_lowercase().contains("command")
                        {
                            let cand = scripts_root.join(s.replace('/', "\\"));
                            if cand.is_file() {
                                parse_clickabledata_recursive(
                                    &cand,
                                    scripts_root,
                                    depth + 1,
                                    visited,
                                    out,
                                );
                            }
                        }
                        k = next;
                        continue;
                    }
                }
                k += 1;
            }
        }
    }

    // 2. Scan for elements["<NAME>"] = ...
    let mut pos = 0usize;
    while let Some(rel) = clean[pos..].find("elements") {
        let start = pos + rel;
        pos = start + 8;
        if start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
            continue;
        }
        let i = skip_ws(bytes, start + 8);
        if i >= bytes.len() || bytes[i] != b'[' {
            continue;
        }
        let j = skip_ws(bytes, i + 1);
        let Some((name, after_str)) = read_lua_string_at(bytes, j) else {
            continue;
        };
        let k = skip_ws(bytes, after_str);
        if k >= bytes.len() || bytes[k] != b']' {
            continue;
        }
        let eq = skip_ws(bytes, k + 1);
        if eq >= bytes.len() || bytes[eq] != b'=' {
            continue;
        }
        if name.trim().is_empty() {
            continue;
        }

        // Look ahead up to 400 bytes for _("hint") or hint = "..."
        let window_end = (eq + 400).min(bytes.len());
        let snippet = &clean[eq + 1..window_end];
        let hint = extract_hint_from_snippet(snippet).unwrap_or_else(|| name.clone());
        out.entry(name).or_insert(hint);
    }
}

fn extract_hint_from_snippet(snippet: &str) -> Option<String> {
    let bytes = snippet.as_bytes();
    // Prefer `_("...")`
    let mut from = 0usize;
    while let Some(rel) = snippet[from..].find("_(") {
        let pos = from + rel;
        from = pos + 2;
        if pos > 0 && (bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_') {
            continue;
        }
        let j = skip_ws(bytes, pos + 2);
        if let Some((s, _)) = read_lua_string_at(bytes, j) {
            if !s.trim().is_empty() {
                return Some(s);
            }
        }
    }
    // Fallback: `hint = "..."`
    if let Some(rel) = snippet.find("hint") {
        let i = skip_ws(bytes, rel + 4);
        if i < bytes.len() && bytes[i] == b'=' {
            let j = skip_ws(bytes, i + 1);
            if let Some((s, _)) = read_lua_string_at(bytes, j) {
                if !s.trim().is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

// =============================================================================
// Pure-Rust EDM v10 Binary Scene Graph & Connector Extractor
// =============================================================================

struct BinReader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> BinReader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    fn ensure(&self, n: usize) -> Result<(), String> {
        if self.p.checked_add(n).is_some_and(|e| e <= self.b.len()) {
            Ok(())
        } else {
            Err(format!("EDM 文件意外截断 (offset=0x{:x}, need={n})", self.p))
        }
    }

    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.ensure(n)?;
        self.p += n;
        Ok(())
    }

    fn u8(&mut self) -> Result<u8, String> {
        self.ensure(1)?;
        let v = self.b[self.p];
        self.p += 1;
        Ok(v)
    }

    fn u16(&mut self) -> Result<u16, String> {
        self.ensure(2)?;
        let v = u16::from_le_bytes([self.b[self.p], self.b[self.p + 1]]);
        self.p += 2;
        Ok(v)
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.ensure(4)?;
        let v = u32::from_le_bytes([
            self.b[self.p],
            self.b[self.p + 1],
            self.b[self.p + 2],
            self.b[self.p + 3],
        ]);
        self.p += 4;
        Ok(v)
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }

    fn f64(&mut self) -> Result<f64, String> {
        self.ensure(8)?;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&self.b[self.p..self.p + 8]);
        self.p += 8;
        Ok(f64::from_le_bytes(arr))
    }

    fn f64_arr<const N: usize>(&mut self) -> Result<[f64; N], String> {
        self.ensure(N * 8)?;
        let mut out = [0.0f64; N];
        for v in &mut out {
            *v = self.f64()?;
        }
        Ok(out)
    }

    fn bytes_slice(&mut self, n: usize) -> Result<&'a [u8], String> {
        self.ensure(n)?;
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }

    fn lstr(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        if n > 65536 {
            return Err(format!("EDM 字符串长度异常 ({n})"));
        }
        let s = self.bytes_slice(n)?;
        Ok(s.iter().map(|&c| c as char).collect())
    }
}

type Mat4 = [[f64; 4]; 4];

fn mat4_ident() -> Mat4 {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0f64; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] = a[i][0] * b[0][j]
                + a[i][1] * b[1][j]
                + a[i][2] * b[2][j]
                + a[i][3] * b[3][j];
        }
    }
    out
}

fn mat4_from_osg(v: [f64; 16]) -> Mat4 {
    [
        [v[0], v[1], v[2], v[3]],
        [v[4], v[5], v[6], v[7]],
        [v[8], v[9], v[10], v[11]],
        [v[12], v[13], v[14], v[15]],
    ]
}

fn mat4_from_trans(t: [f64; 3]) -> Mat4 {
    let mut m = mat4_ident();
    m[3][0] = t[0];
    m[3][1] = t[1];
    m[3][2] = t[2];
    m
}

fn mat4_from_scale(s: [f64; 3]) -> Mat4 {
    let mut m = mat4_ident();
    m[0][0] = s[0];
    m[1][1] = s[1];
    m[2][2] = s[2];
    m
}

fn mat4_from_quat_osg(q: [f64; 4]) -> Mat4 {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if !n.is_finite() || n < 1e-12 {
        return mat4_ident();
    }
    let (x, y, z, w) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (wx, wy, wz) = (w * x, w * y, w * z);
    [
        [1.0 - 2.0 * (yy + zz), 2.0 * (xy + wz), 2.0 * (xz - wy), 0.0],
        [2.0 * (xy - wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz + wx), 0.0],
        [2.0 * (xz + wy), 2.0 * (yz - wx), 1.0 - 2.0 * (xx + yy), 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn mat4_transpose_3x3(m: &Mat4) -> Mat4 {
    [
        [m[0][0], m[1][0], m[2][0], 0.0],
        [m[0][1], m[1][1], m[2][1], 0.0],
        [m[0][2], m[1][2], m[2][2], 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn eval_key_vec3(keys: &[(f64, [f64; 3])]) -> [f64; 3] {
    if keys.is_empty() {
        return [0.0; 3];
    }
    if 0.0 <= keys[0].0 {
        return keys[0].1;
    }
    if 0.0 >= keys[keys.len() - 1].0 {
        return keys[keys.len() - 1].1;
    }
    for w in keys.windows(2) {
        let (t0, v0) = w[0];
        let (t1, v1) = w[1];
        if t0 <= 0.0 && 0.0 <= t1 {
            if (t1 - t0).abs() < 1e-12 {
                return v0;
            }
            let a = (0.0 - t0) / (t1 - t0);
            return [
                v0[0] + (v1[0] - v0[0]) * a,
                v0[1] + (v1[1] - v0[1]) * a,
                v0[2] + (v1[2] - v0[2]) * a,
            ];
        }
    }
    keys[0].1
}

fn eval_key_quat(keys: &[(f64, [f64; 4])]) -> [f64; 4] {
    if keys.is_empty() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    if 0.0 <= keys[0].0 {
        return keys[0].1;
    }
    if 0.0 >= keys[keys.len() - 1].0 {
        return keys[keys.len() - 1].1;
    }
    for w in keys.windows(2) {
        let (t0, q0) = w[0];
        let (t1, mut q1) = w[1];
        if t0 <= 0.0 && 0.0 <= t1 {
            if (t1 - t0).abs() < 1e-12 {
                return q0;
            }
            let a = (0.0 - t0) / (t1 - t0);
            let dot = q0[0] * q1[0] + q0[1] * q1[1] + q0[2] * q1[2] + q0[3] * q1[3];
            if dot < 0.0 {
                q1 = [-q1[0], -q1[1], -q1[2], -q1[3]];
            }
            let q = [
                q0[0] + (q1[0] - q0[0]) * a,
                q0[1] + (q1[1] - q0[1]) * a,
                q0[2] + (q1[2] - q0[2]) * a,
                q0[3] + (q1[3] - q0[3]) * a,
            ];
            let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
            return if n > 1e-12 {
                [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            };
        }
    }
    keys[0].1
}

fn str_at<'a>(strs: &'a [String], idx: u32) -> Result<&'a str, String> {
    strs.get(idx as usize)
        .map(String::as_str)
        .ok_or_else(|| format!("EDM 字符串表越界 ({idx}/{})", strs.len()))
}

fn skip_property(r: &mut BinReader<'_>, strs: &[String]) -> Result<(), String> {
    let tname = str_at(strs, r.u32()?)?;
    let _pname = r.u32()?;
    match tname {
        "model::Property<unsigned int>" | "model::Property<int>" | "model::Property<float>" => {
            r.skip(4)
        }
        "model::Property<osg::Vec2f>" => r.skip(8),
        "model::Property<osg::Vec3f>" => r.skip(12),
        "model::Property<osg::Vec4f>" => r.skip(16),
        "model::Property<osg::Matrixf>" => r.skip(64),
        "model::Property<std::string>" => {
            let _ = r.lstr()?;
            Ok(())
        }
        "model::AnimatedProperty<float>" => {
            let _arg = r.u32()?;
            let cnt = r.u32()? as usize;
            r.skip(cnt * 12)
        }
        "model::AnimatedProperty<osg::Vec2f>" => {
            let _arg = r.u32()?;
            let cnt = r.u32()? as usize;
            r.skip(cnt * 16)
        }
        "model::AnimatedProperty<osg::Vec3f>" => {
            let _arg = r.u32()?;
            let cnt = r.u32()? as usize;
            r.skip(cnt * 20)
        }
        other => Err(format!("不支持的 EDM 属性类型: {other}")),
    }
}

fn skip_props(r: &mut BinReader<'_>, strs: &[String]) -> Result<(), String> {
    let cnt = r.u32()?;
    for _ in 0..cnt {
        skip_property(r, strs)?;
    }
    Ok(())
}

fn skip_material(r: &mut BinReader<'_>, strs: &[String]) -> Result<(), String> {
    let n_actions = r.u32()?;
    for _ in 0..n_actions {
        let key = str_at(strs, r.u32()?)?;
        match key {
            "BLENDING" | "SHADOWS" | "TWO_SIDED" | "CULLING" | "SOFT_PARTICLES" => {
                let _ = r.u8()?;
            }
            "DEPTH_BIAS" | "MATERIAL_ID" | "SHADER_DEFINES" | "MATERIAL_NAME" | "NAME"
            | "SHADER_NAME" => {
                let _ = r.u32()?;
            }
            "VERTEX_FORMAT" => {
                let n = r.u32()? as usize;
                r.skip(n)?;
            }
            "TEXTURE_COORDINATES_CHANNELS" => {
                let n = r.u32()? as usize;
                r.skip(n * 4)?;
            }
            "TEXTURES" => {
                let n = r.u32()? as usize;
                r.skip(n * (7 * 4 + 16 * 4))?;
            }
            "UNIFORMS" | "ANIMATED_UNIFORMS" => {
                skip_props(r, strs)?;
            }
            other => return Err(format!("不支持的 EDM 材质键: {other}")),
        }
    }
    Ok(())
}

fn parse_arg_anim_body(r: &mut BinReader<'_>, is_bone: bool) -> Result<Mat4, String> {
    let base_mat = mat4_from_osg(r.f64_arr::<16>()?);
    let mut pos = r.f64_arr::<3>()?;
    let q_a = r.f64_arr::<4>()?;
    let mut q_b = r.f64_arr::<4>()?;
    let mut scale = r.f64_arr::<3>()?;

    let pos_tracks = r.u32()?;
    for _ in 0..pos_tracks {
        let _arg = r.u32()?;
        let nk = r.u32()? as usize;
        let mut keys = Vec::with_capacity(nk);
        for _ in 0..nk {
            let t = r.f64()?;
            let v = r.f64_arr::<3>()?;
            keys.push((t, v));
        }
        let v0 = eval_key_vec3(&keys);
        pos[0] += v0[0];
        pos[1] += v0[1];
        pos[2] += v0[2];
    }

    let mut m_r_anim = mat4_ident();
    let rot_tracks = r.u32()?;
    for _ in 0..rot_tracks {
        let _arg = r.u32()?;
        let nk = r.u32()? as usize;
        let mut keys = Vec::with_capacity(nk);
        for _ in 0..nk {
            let t = r.f64()?;
            let q = r.f64_arr::<4>()?;
            keys.push((t, q));
        }
        if !keys.is_empty() {
            let q0 = eval_key_quat(&keys);
            m_r_anim = mat4_mul(&mat4_from_quat_osg(q0), &m_r_anim);
        }
    }

    let scale_tracks = r.u32()?;
    for _ in 0..scale_tracks {
        let _arg = r.u32()?;
        let nk_q = r.u32()? as usize;
        let mut qkeys = Vec::with_capacity(nk_q);
        for _ in 0..nk_q {
            let t = r.f64()?;
            let q = r.f64_arr::<4>()?;
            qkeys.push((t, q));
        }
        if !qkeys.is_empty() {
            q_b = eval_key_quat(&qkeys);
        }
        let nk_s = r.u32()? as usize;
        let mut skeys = Vec::with_capacity(nk_s);
        for _ in 0..nk_s {
            let t = r.f64()?;
            let s = r.f64_arr::<3>()?;
            skeys.push((t, s));
        }
        if !skeys.is_empty() {
            let sv = eval_key_vec3(&skeys);
            scale[0] *= sv[0];
            scale[1] *= sv[1];
            scale[2] *= sv[2];
        }
    }

    if is_bone {
        r.skip(16 * 8)?; // inverse bind matrix
    }

    // 3ds Max AffineParts exact OSG reconstruction:
    // M_local = R(q_b)^-1 * S(scale) * R(q_b) * R_anim * R(q_a) * T(pos) * base_mat
    let rb = mat4_from_quat_osg(q_b);
    let rbi = mat4_transpose_3x3(&rb);
    let ms = mat4_mul(&rbi, &mat4_mul(&mat4_from_scale(scale), &rb));
    let ra = mat4_from_quat_osg(q_a);
    let mt = mat4_from_trans(pos);

    let m = mat4_mul(&ms, &mat4_mul(&m_r_anim, &mat4_mul(&ra, &mat4_mul(&mt, &base_mat))));
    Ok(m)
}

fn parse_node(r: &mut BinReader<'_>, strs: &[String]) -> Result<Mat4, String> {
    let tname = str_at(strs, r.u32()?)?;
    let _name = r.lstr()?;
    let _flags = r.u32()?;
    skip_props(r, strs)?;

    match tname {
        "model::Node" => Ok(mat4_ident()),
        "model::TransformNode" => Ok(mat4_from_osg(r.f64_arr::<16>()?)),
        "model::ArgVisibilityNode" => {
            let n_groups = r.u32()?;
            for _ in 0..n_groups {
                let _arg = r.u32()?;
                let n = r.u32()? as usize;
                r.skip(n * 16)?;
            }
            Ok(mat4_ident())
        }
        "model::Bone" => {
            let m = mat4_from_osg(r.f64_arr::<16>()?);
            r.skip(16 * 8)?;
            Ok(m)
        }
        "model::ArgRotationNode"
        | "model::ArgPositionNode"
        | "model::ArgScaleNode"
        | "model::ArgAnimationNode" => parse_arg_anim_body(r, false),
        "model::ArgAnimatedBone" => parse_arg_anim_body(r, true),
        other => Err(format!("不支持的 EDM 节点类型: {other}")),
    }
}

pub fn parse_edm_connectors(edm_path: &Path) -> Result<HashMap<String, [f64; 3]>, String> {
    let data = fs::read(edm_path).map_err(|e| format!("读取 EDM 失败: {e}"))?;
    let mut r = BinReader::new(&data);

    let magic = r.bytes_slice(3)?;
    if magic != b"EDM" {
        return Err("不是有效的 EDM 文件（可能已加密或非标准格式）".to_string());
    }
    let ver = r.u16()?;
    if ver != 10 {
        return Err(format!("暂不支持 EDM v{ver}（当前支持 v10）"));
    }

    let str_len = r.u32()? as usize;
    let raw_strs = r.bytes_slice(str_len)?;
    let trimmed = raw_strs.strip_suffix(&[0]).unwrap_or(raw_strs);
    let strs: Vec<String> = trimmed
        .split(|&b| b == 0)
        .map(|s| s.iter().map(|&c| c as char).collect())
        .collect();

    if str_at(&strs, r.u32()?)? != "model::RootNode" {
        return Err("EDM 根节点不是 model::RootNode".to_string());
    }
    r.skip(8)?;
    let _root_name = r.lstr()?;
    skip_props(&mut r, &strs)?;
    r.skip(16)?; // 4 u32 flags/counts
    r.skip(18 * 8)?; // 3 bounding boxes

    let mat_cnt = r.u32()?;
    for _ in 0..mat_cnt {
        skip_material(&mut r, &strs)?;
    }
    r.skip(8)?; // reserved + max_arg

    let node_cnt = r.u32()? as usize;
    let mut local_mats = Vec::with_capacity(node_cnt);
    for _ in 0..node_cnt {
        local_mats.push(parse_node(&mut r, &strs)?);
    }

    let mut parents = Vec::with_capacity(node_cnt);
    for _ in 0..node_cnt {
        parents.push(r.i32()?);
    }

    // Resolve world matrices with cycle protection
    let mut worlds: Vec<Option<Mat4>> = vec![None; node_cnt];
    fn compute_world(
        idx: usize,
        local_mats: &[Mat4],
        parents: &[i32],
        worlds: &mut [Option<Mat4>],
        depth: usize,
    ) -> Mat4 {
        if let Some(m) = worlds[idx] {
            return m;
        }
        if depth > 128 {
            return local_mats[idx];
        }
        let p = parents[idx];
        let m = if p < 0 || (p as usize) == idx || (p as usize) >= local_mats.len() {
            local_mats[idx]
        } else {
            let pm = compute_world(p as usize, local_mats, parents, worlds, depth + 1);
            mat4_mul(&local_mats[idx], &pm)
        };
        worlds[idx] = Some(m);
        m
    }
    for i in 0..node_cnt {
        compute_world(i, &local_mats, &parents, &mut worlds, 0);
    }

    let _sec_total = r.u32()?;
    let mut connectors = HashMap::new();
    while r.p + 8 <= data.len() {
        let sec_idx = r.u32()?;
        let Ok(sec_name) = str_at(&strs, sec_idx) else {
            break;
        };
        let sec_cnt = r.u32()? as usize;
        if sec_name == "CONNECTORS" {
            for _ in 0..sec_cnt {
                let ctype = str_at(&strs, r.u32()?)?;
                if ctype != "model::Connector" {
                    return Err(format!("CONNECTORS 中出现未知类型: {ctype}"));
                }
                let cname = r.lstr()?;
                let _flags = r.u32()?;
                skip_props(&mut r, &strs)?;
                let parent_node = r.i32()?;
                let _unk1 = r.u32()?;
                if parent_node >= 0 && (parent_node as usize) < node_cnt {
                    if let Some(w) = worlds[parent_node as usize] {
                        let p = [w[3][0], w[3][1], w[3][2]];
                        if p.iter().all(|v| v.is_finite()) {
                            connectors.entry(cname).or_insert(p);
                        }
                    }
                }
            }
            break;
        } else {
            break;
        }
    }

    Ok(connectors)
}

// =============================================================================
// Module Discovery & Extraction Pipeline
// =============================================================================

fn find_files_recursive(dir: &Path, max_depth: usize, pred: &impl Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    if max_depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_file() {
            if pred(&p) {
                out.push(p);
            }
        } else if p.is_dir() {
            find_files_recursive(&p, max_depth - 1, pred, out);
        }
    }
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn extract_module(module_dir: &Path) -> Result<Option<ExportCatalogFile>, String> {
    let mod_name = module_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Unknown".to_string());

    // 1. Check clickabledata.lua -> skip non-clickable (FC3 / low-fidelity) aircraft cleanly
    let cockpit_dir = module_dir.join("Cockpit");
    if !cockpit_dir.is_dir() {
        return Ok(None);
    }
    let mut clickable_files = Vec::new();
    let std_clickable = cockpit_dir.join("Scripts").join("clickabledata.lua");
    if std_clickable.is_file() {
        clickable_files.push(std_clickable);
    } else {
        find_files_recursive(
            &cockpit_dir,
            3,
            &|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("clickabledata.lua"))
            },
            &mut clickable_files,
        );
    }
    if clickable_files.is_empty() {
        return Ok(None);
    }

    // 2. Parse Views.lua
    let views_path = module_dir.join("Views.lua");
    if !views_path.is_file() {
        return Err("缺少 Views.lua".to_string());
    }
    let seats = parse_views_lua(&views_path)?;

    // 3. Parse clickabledata.lua (+ referenced sub-files)
    let mut elements: HashMap<String, String> = HashMap::new();
    let mut visited = HashSet::new();
    for cf in &clickable_files {
        let scripts_root = cf.parent().unwrap_or(&cockpit_dir);
        parse_clickabledata_recursive(cf, scripts_root, 0, &mut visited, &mut elements);
    }

    // 4. Find cockpit .EDM candidates under Cockpit/ (fallback to Shapes/)
    let mut edms = Vec::new();
    find_files_recursive(
        &cockpit_dir,
        3,
        &|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("edm"))
        },
        &mut edms,
    );
    if edms.is_empty() {
        let shapes_dir = module_dir.join("Shapes");
        if shapes_dir.is_dir() {
            find_files_recursive(
                &shapes_dir,
                2,
                &|p| {
                    p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("edm"))
                },
                &mut edms,
            );
        }
    }
    if edms.is_empty() {
        return Err("未找到座舱 .EDM 模型".to_string());
    }

    // Parse candidate EDMs and pick the one with the most clickable connector matches
    let mut best_conns: Option<HashMap<String, [f64; 3]>> = None;
    let mut best_score = 0usize;
    let mut last_err: Option<String> = None;

    for edm in &edms {
        match parse_edm_connectors(edm) {
            Ok(conns) => {
                let mut score = 0usize;
                let lower_map: HashSet<String> =
                    conns.keys().map(|k| k.to_ascii_lowercase()).collect();
                for name in elements.keys() {
                    if conns.contains_key(name) || lower_map.contains(&name.to_ascii_lowercase()) {
                        score += 1;
                    }
                }
                if score == 0 {
                    // Fallback score: count PTR-/PNT_ connectors in EDM
                    score = conns
                        .keys()
                        .filter(|k| {
                            let u = k.to_ascii_uppercase();
                            u.starts_with("PTR-") || u.starts_with("PTR_") || u.starts_with("PNT_") || u.starts_with("PNT-")
                        })
                        .count();
                }
                if score > best_score {
                    best_score = score;
                    best_conns = Some(conns);
                }
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }

    let Some(conns) = best_conns else {
        return Err(last_err.unwrap_or_else(|| "未能解析座舱 EDM".to_string()));
    };

    // Build case-insensitive lookup map for connectors
    let mut conns_lower: HashMap<String, [f64; 3]> = HashMap::with_capacity(conns.len());
    for (k, &v) in &conns {
        conns_lower.entry(k.to_ascii_lowercase()).or_insert(v);
    }

    let mut controls: Vec<ExportControl> = Vec::new();
    let mut used_lower: HashSet<String> = HashSet::new();

    for (name, hint) in &elements {
        let pos = conns
            .get(name)
            .copied()
            .or_else(|| conns_lower.get(&name.to_ascii_lowercase()).copied());
        if let Some(p) = pos {
            used_lower.insert(name.to_ascii_lowercase());
            controls.push(ExportControl {
                name: name.clone(),
                hint: hint.clone(),
                position: [
                    (p[0] * 10000.0).round() / 10000.0,
                    (p[1] * 10000.0).round() / 10000.0,
                    (p[2] * 10000.0).round() / 10000.0,
                ],
            });
        }
    }

    // Fallback for modules that build clickable elements dynamically via Lua loops:
    // include remaining EDM PTR-/PNT_ connectors if static parsing found very few.
    if controls.len() < 30 {
        for (cname, &p) in &conns {
            let low = cname.to_ascii_lowercase();
            if used_lower.contains(&low) {
                continue;
            }
            let up = cname.to_ascii_uppercase();
            if up.starts_with("PTR-")
                || up.starts_with("PTR_")
                || up.starts_with("PNT_")
                || up.starts_with("PNT-")
            {
                controls.push(ExportControl {
                    name: cname.clone(),
                    hint: cname.clone(),
                    position: [
                        (p[0] * 10000.0).round() / 10000.0,
                        (p[1] * 10000.0).round() / 10000.0,
                        (p[2] * 10000.0).round() / 10000.0,
                    ],
                });
            }
        }
    }

    if controls.is_empty() {
        return Err("clickabledata.lua 与 EDM 挂点无匹配".to_string());
    }
    controls.sort_by(|a, b| a.name.cmp(&b.name));

    let unit_type = extract_unit_type_from_entry(&module_dir.join("entry.lua"), &mod_name);

    Ok(Some(ExportCatalogFile {
        format: "dcs-cockpit-controls/1".to_string(),
        aircraft: mod_name,
        unit_type,
        seats,
        controls,
    }))
}

/// Scans all discovered DCS World installations (+ Saved Games user mods) and writes
/// extracted `dcs-cockpit-controls/1` JSON files into `output_dir`.
pub fn scan_and_export_dcs_cockpits(custom_dcs_dir: &str, output_dir: &Path) -> ScanReport {
    let mut report = ScanReport::default();
    let mut aircraft_parents: Vec<PathBuf> = Vec::new();

    for root in discover_dcs_install_roots(custom_dcs_dir) {
        report.dcs_roots.push(root.clone());
        let ma = root.join("Mods").join("aircraft");
        if ma.is_dir() {
            aircraft_parents.push(ma);
        }
    }

    // Also scan Saved Games\DCS*\Mods\aircraft for community full-fidelity mods
    for sg in discover_saved_games_dcs_dirs() {
        let ma = sg.join("Mods").join("aircraft");
        if ma.is_dir() && !aircraft_parents.iter().any(|p| p.eq_ignore_ascii_case_path(&ma)) {
            aircraft_parents.push(ma);
        }
    }

    if aircraft_parents.is_empty() {
        return report;
    }

    let _ = fs::create_dir_all(output_dir);
    let mut seen_unit_types: HashSet<String> = HashSet::new();

    for parent in aircraft_parents {
        let Ok(entries) = fs::read_dir(&parent) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();

        for mod_dir in dirs {
            let mod_name = mod_dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            match extract_module(&mod_dir) {
                Ok(Some(cat)) => {
                    let key = cat.unit_type.to_ascii_lowercase();
                    if !seen_unit_types.insert(key) {
                        continue;
                    }
                    let fname = format!("{}.json", sanitize_filename(&cat.unit_type));
                    let out_path = output_dir.join(fname);
                    match serde_json::to_string_pretty(&cat) {
                        Ok(json) => {
                            if let Err(e) = fs::write(&out_path, format!("{json}\n")) {
                                report.errors.push((mod_name, format!("写入 JSON 失败: {e}")));
                            } else {
                                report.extracted.push((cat.unit_type, cat.controls.len()));
                            }
                        }
                        Err(e) => report.errors.push((mod_name, format!("序列化失败: {e}"))),
                    }
                }
                Ok(None) => {
                    report.skipped_non_clickable.push(mod_name);
                }
                Err(e) => {
                    report.errors.push((mod_name, e));
                }
            }
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_lua_comments_preserves_dashes_in_strings() {
        let src = r#"
-- full line comment
elements["G--PTR"] = default_button(_("Test -- Keep")) -- trailing comment
--[[ block
comment ]]
elements['A--B'] = 1
"#;
        let cleaned = strip_lua_comments(src);
        assert!(cleaned.contains("\"G--PTR\""));
        assert!(cleaned.contains("\"Test -- Keep\""));
        assert!(cleaned.contains("'A--B'"));
        assert!(!cleaned.contains("full line comment"));
        assert!(!cleaned.contains("block"));
    }

    #[test]
    fn parse_vdf_extracts_steam_library_paths() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
        let paths = parse_vdf_values(vdf, "path");
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], r"C:\Program Files (x86)\Steam");
        assert_eq!(paths[1], r"D:\SteamLibrary");
    }

    #[test]
    #[ignore]
    fn live_scan_local_dcs_smoke_test() {
        let out_dir = std::env::temp_dir().join("pico_dcs_gaze_scan_test");
        let _ = fs::remove_dir_all(&out_dir);
        let report = scan_and_export_dcs_cockpits("", &out_dir);
        println!("DCS roots: {:?}", report.dcs_roots);
        println!("Extracted: {:?}", report.extracted);
        println!("Skipped:   {:?}", report.skipped_non_clickable);
        println!("Errors:    {:?}", report.errors);
        println!("Summary:   {}", report.summary_zh());
        assert!(!report.dcs_roots.is_empty());
        assert!(!report.extracted.is_empty());
        let cat = crate::cockpit_snap::CockpitCatalog::load(&[out_dir.clone()]);
        println!("Loaded by CockpitCatalog: {:?}", cat.loaded_aircraft);
        assert_eq!(cat.loaded_aircraft.len(), report.extracted.len());
        let _ = fs::remove_dir_all(&out_dir);
    }
}
