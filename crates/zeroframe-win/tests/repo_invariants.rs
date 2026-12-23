//! Repository invariant tests: `.claude/skills` ↔ `.agents/skills` parity, Rust security source
//! audit across `crates/`, and Windows PowerShell 5.1 verification of `.agents/skills/verify/scripts`.

#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static INV_SEQ: AtomicUsize = AtomicUsize::new(0);

fn repo_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zeroframe-win should be 2 levels under repo root")
        .to_path_buf()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = INV_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("zf-inv-{tag}-{}-{seq}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ===========================================================================
// 1. AgentSkillLinks (.claude/skills/* <-> .agents/skills/*/SKILL.md)
// ===========================================================================

fn skill_link_text(path: &Path) -> Option<String> {
    if let Ok(target) = fs::read_link(path) {
        return Some(target.to_string_lossy().replace('\\', "/"));
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.is_file() {
        fs::read_to_string(path).ok()
    } else {
        None
    }
}

#[test]
fn agent_skill_links() {
    let root = repo_root();
    let claude_skills = root.join(".claude").join("skills");
    let agent_skills = root.join(".agents").join("skills");
    let mut problems = Vec::new();

    if claude_skills.exists() {
        for entry in fs::read_dir(&claude_skills).expect("read .claude/skills") {
            let entry = entry.expect("dir entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let expected_target = format!("../../.agents/skills/{name}");

            match skill_link_text(&path) {
                None => problems.push(format!(
                    ".claude/skills/{name} is a directory, not a link to {expected_target}."
                )),
                Some(actual) if actual != expected_target => problems.push(format!(
                    ".claude/skills/{name} links to `{actual}`, expected `{expected_target}`."
                )),
                Some(_) => {
                    let skill_md = agent_skills.join(&name).join("SKILL.md");
                    if !skill_md.is_file() {
                        problems.push(format!(
                            ".claude/skills/{name} links to {expected_target}, which has no SKILL.md."
                        ));
                    }
                }
            }
        }
    }

    if agent_skills.exists() {
        for entry in fs::read_dir(&agent_skills).expect("read .agents/skills") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() && path.join("SKILL.md").is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let claude_entry = claude_skills.join(&name);
                if fs::symlink_metadata(&claude_entry).is_err() {
                    problems.push(format!(
                        ".agents/skills/{name} has no .claude/skills/{name} link."
                    ));
                }
            }
        }
    }

    assert!(
        problems.is_empty(),
        "Agent skill link parity problems:\n{}",
        problems.join("\n")
    );
}

// ===========================================================================
// 2. Security source audit across crates/
// ===========================================================================

/// Strips `//` line comments, `/* ... */` block comments (including nested), and any trailing
/// `#[cfg(test)]` module so source audits inspect only production executable code.
fn strip_comments_and_tests(src: &str) -> String {
    let prod = match src.find("\n#[cfg(test)]\nmod ") {
        Some(idx) => &src[..idx],
        None => match src.find("\n#[cfg(test)]\r\nmod ") {
            Some(idx) => &src[..idx],
            None => src,
        },
    };

    let bytes = prod.as_bytes();
    let mut out = String::with_capacity(prod.len());
    let mut i = 0;
    let mut in_string = false;
    let mut block_depth = 0usize;

    while i < bytes.len() {
        if block_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }

        if in_string {
            let ch = prod[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            if ch == '\\' && i < bytes.len() {
                let next = prod[i..].chars().next().unwrap();
                out.push(next);
                i += next.len_utf8();
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        let ch = prod[i..].chars().next().unwrap();
        if ch == '"' {
            in_string = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn contains_ident(haystack: &str, ident: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        let left_ok = idx == 0
            || !haystack[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let right_ok = end == haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if left_ok && right_ok {
            return true;
        }
        start = end;
    }
    false
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.file_name().and_then(|n| n.to_str()) == Some("target") {
                continue;
            }
            collect_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn security_source_audit() {
    let root = repo_root();
    let crates_dir = root.join("crates");

    // 1. windows_update.rs: never calls AcceptEula / IsForced / SetIsForced / Commit / RunWizard,
    //    sets AllowSourcePrompts = VARIANT_FALSE, and calls refuse_system().
    let wu_raw = fs::read_to_string(
        crates_dir
            .join("zeroframe-win")
            .join("src")
            .join("windows_update.rs"),
    )
    .expect("read windows_update.rs");
    let wu = strip_comments_and_tests(&wu_raw);
    for forbidden in [
        "AcceptEula",
        "IsForced",
        "SetIsForced",
        "Commit",
        "RunWizard",
    ] {
        assert!(
            !contains_ident(&wu, forbidden),
            "windows_update.rs must NEVER call `{forbidden}`"
        );
    }
    assert!(
        wu.contains("SetAllowSourcePrompts(VARIANT_FALSE)"),
        "windows_update.rs must set AllowSourcePrompts = VARIANT_FALSE"
    );
    assert!(
        wu.contains("refuse_system()"),
        "windows_update.rs must call refuse_system()"
    );

    // 2. refuse_system() guards driver_catalog.rs and device_drivers.rs mutations.
    for file in ["driver_catalog.rs", "device_drivers.rs"] {
        let raw = fs::read_to_string(crates_dir.join("zeroframe-win").join("src").join(file))
            .unwrap_or_else(|e| panic!("read {file}: {e}"));
        let prod = strip_comments_and_tests(&raw);
        assert!(
            prod.contains("refuse_system()"),
            "{file} must guard mutations with refuse_system()"
        );
    }

    // 3. No remove_dir_all in driver_folders (security.rs).
    let sec_raw = fs::read_to_string(
        crates_dir
            .join("zeroframe-win")
            .join("src")
            .join("security.rs"),
    )
    .expect("read security.rs");
    let sec = strip_comments_and_tests(&sec_raw);
    let df_start = sec
        .find("pub mod driver_folders")
        .expect("security.rs must define pub mod driver_folders");
    let driver_folders_src = &sec[df_start..];
    assert!(
        !contains_ident(driver_folders_src, "remove_dir_all"),
        "driver_folders must NEVER call remove_dir_all (must use reparse-safe delete_tree)"
    );

    // 4. No OpenProcess in processes.rs (Vanguard safety).
    let proc_raw = fs::read_to_string(
        crates_dir
            .join("zeroframe-win")
            .join("src")
            .join("processes.rs"),
    )
    .expect("read processes.rs");
    let proc_src = strip_comments_and_tests(&proc_raw);
    assert!(
        !contains_ident(&proc_src, "OpenProcess"),
        "processes.rs must NEVER call OpenProcess (Vanguard anti-cheat safety)"
    );

    // 5. check_db_and_side_files runs before SQLite open (self.migrate()) in database.rs.
    let db_raw = fs::read_to_string(
        crates_dir
            .join("zeroframe-core")
            .join("src")
            .join("storage")
            .join("database.rs"),
    )
    .expect("read database.rs");
    let db_src = strip_comments_and_tests(&db_raw);
    let open_fn_start = db_src
        .find("pub fn open(")
        .expect("ZeroframeDatabase::open must exist");
    let open_fn = &db_src[open_fn_start..];
    let check_pos = open_fn
        .find("check_db_and_side_files")
        .expect("ZeroframeDatabase::open must call check_db_and_side_files");
    let migrate_pos = open_fn
        .find("db.migrate()")
        .expect("ZeroframeDatabase::open must call db.migrate()");
    assert!(
        check_pos < migrate_pos,
        "check_db_and_side_files must run BEFORE SQLite open/migrate"
    );

    // 6. WinHttp is the only HTTP downloader across crates/ (no reqwest / ureq / curl).
    let mut crate_files = Vec::new();
    collect_files(&crates_dir, &mut crate_files);
    let mut saw_winhttp = false;
    for path in crate_files {
        let ext = path.extension().and_then(|e| e.to_str());
        let name = path.file_name().and_then(|n| n.to_str());
        let is_cargo = name == Some("Cargo.toml");
        let is_src_rs = ext == Some("rs") && path.components().any(|c| c.as_os_str() == "src");
        if !is_cargo && !is_src_rs {
            continue;
        }
        let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
        let text = if is_src_rs {
            strip_comments_and_tests(&raw)
        } else {
            raw
        };
        if text.contains("WinHttpOpen") {
            saw_winhttp = true;
        }
        for forbidden_http in ["reqwest", "ureq", "curl"] {
            assert!(
                !contains_ident(&text, forbidden_http),
                "{path:?} must not use `{forbidden_http}`; WinHttp is the only HTTP client"
            );
        }
    }
    assert!(saw_winhttp, "expected WinHttpOpen usage in crates/");

    // 7. #![forbid(unsafe_code)] in zeroframe-core and zeroframe-cli.
    for crate_name in ["zeroframe-core", "zeroframe-cli"] {
        let lib_rs = fs::read_to_string(crates_dir.join(crate_name).join("src").join("lib.rs"))
            .unwrap_or_else(|e| panic!("read {crate_name}/src/lib.rs: {e}"));
        assert!(
            lib_rs.contains("#![forbid(unsafe_code)]"),
            "{crate_name}/src/lib.rs must contain #![forbid(unsafe_code)]"
        );
    }
}

// ===========================================================================
// 3. Verify scripts PowerShell 5.1 check
// ===========================================================================

fn ps_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

#[test]
fn verify_scripts_ps51() {
    let root = repo_root();
    let scripts_dir = root
        .join(".agents")
        .join("skills")
        .join("verify")
        .join("scripts");
    let launcher = scripts_dir.join("JobLauncher.ps1");
    assert!(
        launcher.is_file(),
        "expected JobLauncher.ps1 at {}",
        launcher.display()
    );

    let tmp = TempDir::new("verify-ps51");
    let staged_dir = tmp.path().join("staged");
    fs::create_dir_all(&staged_dir).unwrap();
    fs::write(staged_dir.join(".zeroframe-0123abcd.tmp"), "match1").unwrap();
    fs::write(staged_dir.join(".zeroframe-fedcba98.tmp"), "match2").unwrap();
    fs::write(staged_dir.join(".zeroframe-notes.tmp"), "ignore-notes").unwrap();
    fs::write(staged_dir.join(".zeroframe-ABCDEF12.tmp"), "ignore-upper").unwrap();

    let remove_dir = tmp.path().join("remove-staged");
    fs::create_dir_all(&remove_dir).unwrap();
    fs::write(remove_dir.join(".zeroframe-0123abcd.tmp"), "staged").unwrap();

    let keep_dir = tmp.path().join("remove-other");
    fs::create_dir_all(&keep_dir).unwrap();
    fs::write(keep_dir.join(".zeroframe-89ab0123.tmp"), "staged").unwrap();
    fs::write(keep_dir.join("kept.txt"), "kept").unwrap();

    let checklist_script = scripts_dir.join("checklist-html.ps1");
    let nvidia_nip_script = scripts_dir.join("nvidia-nip.ps1");

    let ps_script = format!(
        r#"$ErrorActionPreference = 'Stop'
. {launcher}

# 1. Confirm-PageReady
$page = [Text.Encoding]::ASCII.GetBytes('<!doctype html><html><head><script src="/verify-test/@vite/client"></script></head></html>')
$other = [Text.Encoding]::ASCII.GetBytes('<!doctype html><html><body>no marker</body></html>')
function New-Event([bool]$Set) {{ [Threading.EventWaitHandle]::new($Set, [Threading.EventResetMode]::ManualReset) }}
function New-JobStandIn($Ended) {{
    $job = [pscustomobject]@{{ Ended = $Ended }}
    $job | Add-Member -MemberType ScriptMethod -Name Wait -Value {{ param($ms) $this.Ended.WaitOne($ms) }}
    $job
}}
$clock = [Diagnostics.Stopwatch]::new()
"confirm-clear=$(Confirm-PageReady $page $page.Length $page.Length '/verify-test/@vite/client' $clock 60000 (New-Event $false) (New-JobStandIn (New-Event $false)))"
"confirm-no-marker=$(Confirm-PageReady $other $other.Length $other.Length '/verify-test/@vite/client' $clock 60000 (New-Event $false) (New-JobStandIn (New-Event $false)))"
"confirm-short=$(Confirm-PageReady $page ($page.Length - 1) $page.Length '/verify-test/@vite/client' $clock 60000 (New-Event $false) (New-JobStandIn (New-Event $false)))"
"confirm-stopped=$(Confirm-PageReady $page $page.Length $page.Length '/verify-test/@vite/client' $clock 60000 (New-Event $true) (New-JobStandIn (New-Event $false)))"

# 2. Get-VerifyStagedFile & Remove-VerifyFolder
$matched = @(Get-VerifyStagedFile {staged_dir} | ForEach-Object {{ Split-Path -Leaf $_ }} | Sort-Object) -join '|'
"staged-match=$matched"

Remove-VerifyFolder {remove_dir}
"folder-staged=$(Test-Path -LiteralPath {remove_dir})"

Remove-VerifyFolder {keep_dir}
"folder-other=$(Test-Path -LiteralPath {keep_dir})|$(Test-Path -LiteralPath (Join-Path {keep_dir} 'kept.txt'))"

# 3. ConvertTo-PrintableText
"printable-plain=$(ConvertTo-PrintableText 'VALORANT Global')"
$bmp = "a$([char]7)$([char]27)$([char]9)$([char]0x200E)b"
"printable-bmp=$(ConvertTo-PrintableText $bmp)"

# 4. Missing file read returns empty
"read-missing=[$(Read-LogText {missing_file})]"

# 5. Parse-check checklist-html.ps1 and nvidia-nip.ps1 if present (Phase 6 path ready)
foreach ($p in @({checklist}, {nvidia_nip})) {{
    if (Test-Path -LiteralPath $p) {{
        $tokens = $null
        $errors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($p, [ref]$tokens, [ref]$errors)
        if ($errors -and $errors.Count -gt 0) {{
            throw "PS51 parse errors in $p : $($errors[0].Message)"
        }}
    }}
}}
"parse-ok=True"
"#,
        launcher = ps_quote(&launcher),
        staged_dir = ps_quote(&staged_dir),
        remove_dir = ps_quote(&remove_dir),
        keep_dir = ps_quote(&keep_dir),
        missing_file = ps_quote(&tmp.path().join("does-not-exist.log")),
        checklist = ps_quote(&checklist_script),
        nvidia_nip = ps_quote(&nvidia_nip_script),
    );

    let script_path = tmp.path().join("verify-check.ps1");
    fs::write(&script_path, ps_script).expect("write temp PS1");

    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_path.to_string_lossy(),
        ])
        .output()
        .expect("run Windows PowerShell 5.1");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "PowerShell 5.1 check failed ({:?}):\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}",
        output.status.code()
    );

    let mut kv = std::collections::BTreeMap::new();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once('=') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    assert_eq!(kv.get("confirm-clear").map(String::as_str), Some("True"));
    assert_eq!(
        kv.get("confirm-no-marker").map(String::as_str),
        Some("False")
    );
    assert_eq!(kv.get("confirm-short").map(String::as_str), Some("False"));
    assert_eq!(kv.get("confirm-stopped").map(String::as_str), Some("False"));
    assert_eq!(
        kv.get("staged-match").map(String::as_str),
        Some(".zeroframe-0123abcd.tmp|.zeroframe-fedcba98.tmp")
    );
    assert_eq!(kv.get("folder-staged").map(String::as_str), Some("False"));
    assert_eq!(
        kv.get("folder-other").map(String::as_str),
        Some("True|True")
    );
    assert_eq!(
        kv.get("printable-plain").map(String::as_str),
        Some("VALORANT Global")
    );
    assert_eq!(
        kv.get("printable-bmp").map(String::as_str),
        Some(r"a\u0007\u001B\u0009\u200Eb")
    );
    assert_eq!(kv.get("read-missing").map(String::as_str), Some("[]"));
    assert_eq!(kv.get("parse-ok").map(String::as_str), Some("True"));
}
