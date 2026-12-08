//! Development-time checks for the single-upstream rvbench worker workspace.
//!
//! `xtask vendors` prints the vendor table (read-only); `xtask check` validates
//! every `vendors/*/` against its `vendor.toml` + `Cargo.toml` pair. Both accept
//! `--root <path>` (default: current directory).
//!
//! # Why parse manifests by hand instead of `cargo metadata`?
//!
//! Every vendor is pinned to exactly one `[[bin]]`, so `[package]` plus a single
//! `[[bin]]` fully describes the artifact. If a vendor ever grows a second bin, or
//! a feature starts to influence the binary name, this shortcut is no longer sound
//! and the tool must migrate to `cargo metadata`. The reader below is a TOML
//! subset (scalars, string arrays, comments, section headers), not real TOML.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

const USAGE: &str = "usage: xtask <vendors|check|build-ui> [--root <path>]";

fn main() {
    match run() {
        Ok(code) => process::exit(code),
        Err(msg) => {
            eprintln!("error: {msg}");
            process::exit(2);
        }
    }
}

fn run() -> Result<i32, String> {
    let mut root: Option<PathBuf> = None;
    let mut command: Option<String> = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = Some(PathBuf::from(args.next().ok_or("--root expects a path")?)),
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(0);
            }
            other if other.starts_with("--root=") => root = Some(PathBuf::from(&other[7..])),
            other if other.starts_with('-') => {
                return Err(format!("unknown flag `{other}`; {}", USAGE));
            }
            other => {
                if command.replace(other.to_string()).is_some() {
                    return Err(format!("unexpected extra argument `{other}`; {}", USAGE));
                }
            }
        }
    }
    let root = match root {
        Some(path) => path,
        None => env::current_dir().map_err(|e| format!("cannot resolve current directory: {e}"))?,
    };
    if !root.join("vendors").is_dir() {
        return Err(format!(
            "no `vendors/` under {}; pass --root",
            root.display()
        ));
    }
    match command.as_deref() {
        Some("vendors") => print_vendors(&root).map(|()| 0),
        Some("check") => check_all(&root),
        Some("build-ui") => build_webui(&root).map(|()| 0),
        Some(other) => Err(format!("unknown command `{other}`; {}", USAGE)),
        None => Err(format!("missing command; {}", USAGE)),
    }
}

// ---------------------------------------------------------------- TOML subset

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Int(i64),
    Arr(Vec<String>),
    /// Construct we do not model (`{ .. }`, booleans); keeps real Cargo.toml files parseable.
    Opaque,
}

#[derive(Debug, Default)]
struct Section {
    name: String,
    array: bool,
    entries: Vec<(String, Value)>,
}

impl Section {
    fn get(&self, key: &str) -> Option<&Value> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }
    fn str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Value::Str(text)) => Some(text),
            _ => None,
        }
    }
    fn arr(&self, key: &str) -> Option<&[String]> {
        match self.get(key) {
            Some(Value::Arr(items)) => Some(items),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct Manifest {
    sections: Vec<Section>,
}

impl Manifest {
    fn parse(text: &str) -> Result<Manifest, String> {
        let mut out = Manifest {
            sections: vec![Section::default()],
        }; // implicit root table
        for (index, raw) in text.lines().enumerate() {
            let lineno = index + 1;
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                let (name, array) =
                    parse_header(line).map_err(|e| format!("line {lineno}: {e}"))?;
                out.sections.push(Section {
                    name,
                    array,
                    entries: Vec::new(),
                });
                continue;
            }
            let eq = line
                .find('=')
                .ok_or_else(|| format!("line {lineno}: expected `key = value`"))?;
            let key = line[..eq].trim();
            // Dotted keys (`edition.workspace = true`) are workspace plumbing we never read.
            if key.is_empty()
                || key.contains('.')
                || key.contains('"')
                || key.contains(char::is_whitespace)
            {
                continue;
            }
            let value = parse_value(line[eq + 1..].trim())
                .map_err(|e| format!("line {lineno}: `{key}`: {e}"))?;
            out.sections
                .last_mut()
                .expect("root section")
                .entries
                .push((key.to_string(), value));
        }
        Ok(out)
    }

    fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name && !s.array)
    }

    fn arrays(&self, name: &str) -> Vec<&Section> {
        self.sections
            .iter()
            .filter(|s| s.name == name && s.array)
            .collect()
    }
}

fn parse_header(line: &str) -> Result<(String, bool), String> {
    let parsed = if let Some(rest) = line.strip_prefix("[[") {
        rest.strip_suffix("]]").map(|name| (name, true))
    } else {
        line.strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .map(|name| (name, false))
    };
    match parsed {
        Some((name, array)) if !name.trim().is_empty() => Ok((name.trim().to_string(), array)),
        _ => Err(format!("malformed section header `{line}`")),
    }
}

fn strip_comment(line: &str) -> &str {
    let (bytes, mut in_string, mut i) = (line.as_bytes(), false, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'#' if !in_string => return &line[..i],
            b'"' => in_string = !in_string,
            b'\\' if in_string => i += 1,
            _ => {}
        }
        i += 1;
    }
    line
}

fn parse_value(raw: &str) -> Result<Value, String> {
    if raw.starts_with("\"\"\"") || raw.starts_with("'''") {
        return Err("multi-line strings are not supported".to_string());
    }
    if raw.starts_with('"') {
        return Ok(Value::Str(parse_string(raw)?));
    }
    if raw.starts_with('[') {
        return Ok(Value::Arr(parse_array(raw)?));
    }
    if raw.starts_with('{') {
        return Ok(Value::Opaque);
    }
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if let Ok(number) = compact.parse::<i64>() {
        return Ok(Value::Int(number));
    }
    if compact == "true" || compact == "false" || raw.starts_with('\'') {
        return Ok(Value::Opaque);
    }
    Err(format!("unsupported value `{}`", preview(raw)))
}

fn parse_string(raw: &str) -> Result<String, String> {
    let (text, rest) = scan_string(raw)?;
    if !rest.trim().is_empty() {
        return Err(format!("trailing text after string: `{}`", preview(rest)));
    }
    Ok(text)
}

/// Scans a leading double-quoted literal, returning it plus the remainder.
fn scan_string(raw: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = raw.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((out, &raw[i + 1..])),
            '\\' => match chars.next() {
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, other)) => return Err(format!("unsupported escape `\\{other}`")),
                None => return Err("unterminated string".to_string()),
            },
            _ => out.push(c),
        }
    }
    Err("unterminated string".to_string())
}

fn parse_array(raw: &str) -> Result<Vec<String>, String> {
    let mut rest = raw.strip_prefix('[').ok_or("array must start with `[`")?;
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(']') {
            if !after.trim().is_empty() {
                return Err(format!("trailing text after array: `{}`", preview(after)));
            }
            return Ok(out);
        }
        if !rest.starts_with('"') {
            return Err(format!(
                "array elements must be strings, found `{}`",
                preview(rest)
            ));
        }
        let (item, after) = scan_string(rest)?;
        out.push(item);
        rest = after.trim_start();
        match rest.strip_prefix(',') {
            Some(after_comma) => rest = after_comma,
            None if rest.starts_with(']') => {}
            None => {
                return Err(format!(
                    "expected `,` or `]` in array, found `{}`",
                    preview(rest)
                ));
            }
        }
    }
}

fn preview(s: &str) -> String {
    let trimmed = s.trim();
    let cut: String = trimmed.chars().take(24).collect();
    if cut.chars().count() < trimmed.chars().count() {
        format!("{cut}...")
    } else {
        cut
    }
}

// ------------------------------------------------------------ vendor listing

fn vendor_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let dir = root.join("vendors");
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // `_template` and dot dirs are skeletons, never vendored.
        if path.is_dir() && !name.starts_with('_') && !name.starts_with('.') {
            out.push((name, path));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn print_vendors(root: &Path) -> Result<(), String> {
    let mut rows: Vec<[String; 5]> = Vec::new();
    for (name, dir) in vendor_dirs(root)? {
        let meta = fs::read_to_string(dir.join("vendor.toml"))
            .ok()
            .and_then(|t| Manifest::parse(&t).ok());
        if meta.is_none() {
            eprintln!("warn: vendors/{name}/vendor.toml is missing or unparsable");
        }
        let chips = meta
            .as_ref()
            .and_then(|m| m.section(""))
            .and_then(|s| s.arr("chips"));
        let chips = chips
            .map(|items| items.join(","))
            .unwrap_or_else(|| "-".to_string());
        rows.push([
            name,
            field(&meta, "package"),
            field(&meta, "bin"),
            chips,
            field(&meta, "default_chip"),
        ]);
    }
    if rows.is_empty() {
        println!("no vendors found under vendors/");
        return Ok(());
    }
    let headers = ["vendor", "package", "bin", "chips", "default_chip"];
    let mut widths = [0usize; 5];
    for (i, header) in headers.iter().enumerate() {
        widths[i] = header.chars().count();
    }
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let table: Vec<[&str; 5]> = std::iter::once(headers)
        .chain(rows.iter().map(|r| {
            [
                r[0].as_str(),
                r[1].as_str(),
                r[2].as_str(),
                r[3].as_str(),
                r[4].as_str(),
            ]
        }))
        .collect();
    for cells in &table {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                line.push_str("  ");
            }
            line.push_str(cell);
            for _ in cell.chars().count()..widths[i] {
                line.push(' ');
            }
        }
        println!("{}", line.trim_end());
    }
    Ok(())
}

fn field(meta: &Option<Manifest>, key: &str) -> String {
    meta.as_ref()
        .and_then(|m| m.section(""))
        .and_then(|s| s.str(key))
        .unwrap_or("-")
        .to_string()
}

// ---------------------------------------------------------------- validation

fn check_all(root: &Path) -> Result<i32, String> {
    let vendors = vendor_dirs(root)?;
    let mut errors = Vec::new();
    for (name, dir) in &vendors {
        errors.extend(check_vendor(name, dir));
    }
    // 单文件 WebUI 的产物一致性：src-ui/ 是唯一真相源，webui/console.html 是生成物。
    errors.extend(check_webui(root));
    if errors.is_empty() {
        println!("ok: {} vendor(s) (+ webui build in sync)", vendors.len());
        return Ok(0);
    }
    for error in &errors {
        eprintln!("error: {error}");
    }
    eprintln!("{} error(s) in {} vendor(s)", errors.len(), vendors.len());
    Ok(1)
}

// ------------------------------------------------------------------ webui

/// 模块化源码目录（唯一真相源）。
fn webui_src(root: &Path) -> PathBuf {
    root.join("crates/worker-webui/src-ui")
}

/// 生成物：嵌入到 `rvbench-worker-webui` 的单文件控制台。
fn webui_out(root: &Path) -> PathBuf {
    root.join("crates/worker-webui/webui/console.html")
}

/// 按 `src-ui/manifest.txt` 的顺序拼出单文件。
///
/// 必须与 `crates/worker-webui/build-ui.py` 逐字节一致：两边都按 LF 归一化、
/// 都 rstrip 每段末尾换行。任何一侧改动都要同步另一侧，否则 `check` 会报漂移。
fn assemble_webui(src: &Path) -> Result<String, String> {
    let read = |path: &Path| -> Result<String, String> {
        fs::read_to_string(path)
            .map(|text| text.replace("\r\n", "\n"))
            .map_err(|error| format!("cannot read {}: {error}", path.display()))
    };
    let head = read(&src.join("head.html"))?;
    let head = head.trim_end_matches('\n');
    let manifest = read(&src.join("manifest.txt"))?;
    let mut css: Vec<String> = Vec::new();
    let mut js: Vec<String> = Vec::new();
    for raw in manifest.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (kind, rel) = line
            .split_once(':')
            .ok_or_else(|| format!("manifest 行缺少 `kind:path` 形式：`{line}`"))?;
        let body = read(&src.join(rel))?;
        let body = body.trim_end_matches('\n');
        let part = format!("/* ===== {rel} ===== */\n{body}");
        match kind {
            "css" => css.push(part),
            "js" => js.push(part),
            other => return Err(format!("manifest 里有未知类型 `{other}`：`{line}`")),
        }
    }
    Ok(format!(
        "{head}\n<style>\n{}\n</style></head><body>\n<div class=\"boot\">正在加载控制台…</div>\n<script>\n\"use strict\";\n{}\n</script></body></html>\n",
        css.join("\n"),
        js.join("\n")
    ))
}

fn check_webui(root: &Path) -> Vec<String> {
    let src = webui_src(root);
    if !src.is_dir() {
        return Vec::new();
    }
    let built = match assemble_webui(&src) {
        Ok(text) => text,
        Err(error) => return vec![format!("crates/worker-webui/src-ui: {error}")],
    };
    let out = webui_out(root);
    let current = match fs::read(&out) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).replace("\r\n", "\n"),
        Err(error) => {
            return vec![format!(
                "crates/worker-webui/webui/console.html: cannot read: {error}"
            )];
        }
    };
    if current != built {
        return vec![format!(
            "crates/worker-webui/webui/console.html 与 src-ui 漂移（产物 {} 字节 / 应为 {} 字节）：跑 `cargo run -p xtask -- build-ui` 重新生成，不要手改产物",
            current.len(),
            built.len()
        )];
    }
    Vec::new()
}

fn build_webui(root: &Path) -> Result<(), String> {
    let src = webui_src(root);
    if !src.is_dir() {
        return Err(format!(
            "{} 不存在：这不是 worker-core 工作区？",
            src.display()
        ));
    }
    let built = assemble_webui(&src)?;
    let out = webui_out(root);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let bytes = built.as_bytes();
    fs::write(&out, bytes).map_err(|error| format!("cannot write {}: {error}", out.display()))?;
    println!("wrote {} ({} bytes)", out.display(), bytes.len());
    Ok(())
}

fn check_vendor(name: &str, dir: &Path) -> Vec<String> {
    let label = format!("vendors/{name}");
    let mut errors = Vec::new();
    let text = match fs::read_to_string(dir.join("vendor.toml")) {
        Ok(text) => text,
        Err(e) => return vec![format!("{label}/vendor.toml: cannot read: {e}")],
    };
    let meta = match Manifest::parse(&text) {
        Ok(meta) => meta,
        Err(e) => return vec![format!("{label}/vendor.toml: {e}")],
    };
    let Some(root) = meta.section("") else {
        return errors;
    };
    let vendor_name = require(root, "name", &label, &mut errors);
    let package = require(root, "package", &label, &mut errors);
    let bin = require(root, "bin", &label, &mut errors);
    let chips = root.arr("chips").map(|items| items.to_vec());
    if chips.is_none() {
        errors.push(format!("{label}: missing key `chips`"));
    }
    if let Some(found) = vendor_name
        && found != name
    {
        errors.push(format!(
            "{label}: vendor.toml `name` is `{found}`, expected `{name}`"
        ));
    }
    check_cargo(dir, &label, package, bin, &mut errors);
    if let Some(chips) = &chips {
        for (i, chip) in chips.iter().enumerate() {
            if chips[..i].contains(chip) {
                errors.push(format!("{label}: duplicate chip `{chip}`"));
            }
        }
        if let Some(default) = root.str("default_chip")
            && !chips.iter().any(|chip| chip == default)
        {
            errors.push(format!(
                "{label}: default_chip `{default}` is not listed in chips"
            ));
        }
        check_chips(dir, &label, chips, &mut errors);
    }
    errors
}

fn require<'a>(
    section: &'a Section,
    key: &str,
    label: &str,
    errors: &mut Vec<String>,
) -> Option<&'a str> {
    match section.str(key) {
        Some(value) => Some(value),
        None => {
            errors.push(format!("{label}/vendor.toml: missing key `{key}`"));
            None
        }
    }
}

fn check_cargo(
    dir: &Path,
    label: &str,
    package: Option<&str>,
    bin: Option<&str>,
    errors: &mut Vec<String>,
) {
    let parsed = fs::read_to_string(dir.join("Cargo.toml"))
        .map_err(|e| format!("cannot read: {e}"))
        .and_then(|text| Manifest::parse(&text));
    let cargo = match parsed {
        Ok(cargo) => cargo,
        Err(e) => {
            errors.push(format!("{label}/Cargo.toml: {e}"));
            return;
        }
    };
    match cargo.section("package") {
        None => errors.push(format!("{label}/Cargo.toml: missing [package] section")),
        Some(section) => match (section.str("name"), package) {
            (None, _) => errors.push(format!("{label}/Cargo.toml: [package] has no `name`")),
            (Some(found), Some(expected)) if found != expected => errors.push(format!(
                "{label}/Cargo.toml: [package] name `{found}` != vendor.toml `{expected}`"
            )),
            _ => {}
        },
    }
    let bins = cargo.arrays("bin");
    if bins.len() != 1 {
        errors.push(format!(
            "{label}/Cargo.toml: expected exactly one [[bin]], found {}",
            bins.len()
        ));
        return;
    }
    match (bins[0].str("name"), bin) {
        (None, _) => errors.push(format!("{label}/Cargo.toml: [[bin]] has no `name`")),
        (Some(found), Some(expected)) if found != expected => errors.push(format!(
            "{label}/Cargo.toml: [[bin]] name `{found}` != vendor.toml `{expected}`"
        )),
        _ => {}
    }
}

/// Compares `vendor.toml` chips with the `id: "..."` literals of `src/vendor.rs`.
fn check_chips(dir: &Path, label: &str, chips: &[String], errors: &mut Vec<String>) {
    // Phase 0 shells ship without `CHIPS`; Phase 1 must turn this warning into a hard error.
    let source = match fs::read_to_string(dir.join("src/vendor.rs")) {
        Ok(source) if source.contains("CHIPS") => source,
        _ => {
            println!("warn: {label}/src/vendor.rs has no CHIPS yet (Phase 0 shell)");
            return;
        }
    };
    let mut declared = match extract_chip_ids(&source) {
        Ok(ids) => ids,
        Err(e) => {
            errors.push(format!("{label}/src/vendor.rs: {e}"));
            return;
        }
    };
    for (i, id) in declared.iter().enumerate() {
        if declared[..i].contains(id) {
            errors.push(format!("{label}/src/vendor.rs: duplicate chip id `{id}`"));
        }
    }
    let mut want = chips.to_vec();
    want.sort();
    declared.sort();
    if want != declared {
        let missing: Vec<&String> = want
            .iter()
            .filter(|chip| !declared.contains(chip))
            .collect();
        let extra: Vec<&String> = declared
            .iter()
            .filter(|chip| !want.contains(chip))
            .collect();
        errors.push(format!(
            "{label}: chips != src/vendor.rs CHIPS (missing {missing:?}, extra {extra:?})"
        ));
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Collects every `id: "literal"` literal (spacing tolerated) from a `CHIPS` block.
fn extract_chip_ids(source: &str) -> Result<Vec<String>, String> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let starts_token = bytes[i] == b'i'
            && bytes[i..].starts_with(b"id")
            && (i == 0 || !is_ident_byte(bytes[i - 1]));
        if starts_token {
            let colon = skip_ws(bytes, i + 2);
            if colon < bytes.len() && bytes[colon] == b':' {
                let quote = skip_ws(bytes, colon + 1);
                if quote < bytes.len() && bytes[quote] == b'"' {
                    let close = bytes[quote + 1..]
                        .iter()
                        .position(|b| *b == b'"')
                        .ok_or("unterminated string literal in CHIPS")?;
                    let end = quote + 1 + close;
                    out.push(source[quote + 1..end].to_string());
                    i = end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalars() {
        let manifest = Manifest::parse("name = \"spacemit\"\nschema = 1\n").expect("parse");
        let root = manifest.section("").expect("root");
        assert_eq!(root.str("name"), Some("spacemit"));
        assert_eq!(root.get("schema"), Some(&Value::Int(1)));
    }

    #[test]
    fn parses_string_arrays() {
        let manifest = Manifest::parse("chips = [\"k1\", \"k3\"]\n").expect("parse");
        let chips = manifest
            .section("")
            .and_then(|s| s.arr("chips"))
            .expect("chips");
        assert_eq!(
            chips.iter().map(String::as_str).collect::<Vec<_>>(),
            ["k1", "k3"]
        );
    }

    #[test]
    fn parses_comments_blank_lines_and_sections() {
        let text = "# vendor crate\n[package]\nname = \"rvbench-worker-spacemit\" # trailing comment\nedition.workspace = true\n\n[[bin]]\nname = \"rvbench-worker-spacemit\"\n\n[[bin]]\nname = \"second-bin\"\n";
        let manifest = Manifest::parse(text).expect("parse");
        assert_eq!(
            manifest.section("package").and_then(|s| s.str("name")),
            Some("rvbench-worker-spacemit")
        );
        let bins = manifest.arrays("bin");
        assert_eq!(bins.len(), 2);
        assert_eq!(bins[1].str("name"), Some("second-bin"));
    }

    #[test]
    fn extracts_chip_ids_from_chips_block() {
        let text = "pub const CHIPS: &[ChipDescriptor] = &[\n    ChipDescriptor { id: \"spacemit-k1\" },\n    ChipDescriptor { id :  \"spacemit-k3\" },\n    ChipDescriptor { id:\"spacemit-k5\" },\n];\n";
        let ids = extract_chip_ids(text).expect("extract");
        assert_eq!(ids, vec!["spacemit-k1", "spacemit-k3", "spacemit-k5"]);
    }

    #[test]
    fn rejects_unsupported_values() {
        assert!(Manifest::parse("chips = [a, b]\n").is_err());
        assert!(Manifest::parse("blob = \"\"\"\nmulti\n\"\"\"\n").is_err());
        assert!(Manifest::parse("blob = \"unterminated\n").is_err());
    }
}
