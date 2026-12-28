//! Zero-token local directory packager & secret pre-flight scanner.
//! Uses `git ls-files` inside Git repos (respecting `.gitignore` natively) with a clean
//! directory-walk fallback, skips binaries/build dirs, scans for high-confidence secrets,
//! and writes <= 10 Markdown bundle volumes compatible with Gemini Web's 10-file upload cap.

use crate::web_gemini::{PackDirOptions, PackDirResult, SecretHit, WebGeminiError};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_UPLOAD_FILES: usize = 10;
pub const MAX_GEMINI_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const DEFAULT_MAX_VOLUME_BYTES: usize = 4 * 1024 * 1024;
const MAX_SINGLE_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SECRET_SAMPLE_HITS: usize = 32;

const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    "ui-dist",
    "artifacts",
    ".tmp",
    ".history",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".idea",
    ".vs",
];

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "icns", "bmp", "svgz", "pdf", "zip", "gz", "tgz",
    "tar", "7z", "rar", "zst", "xz", "exe", "dll", "so", "dylib", "pdb", "obj", "o", "a", "lib",
    "wasm", "vsix", "dmg", "msi", "pkg", "deb", "rpm", "mp3", "mp4", "wav", "mov", "avi", "mkv",
    "woff", "woff2", "ttf", "otf", "eot", "sqlite", "sqlite3", "db", "db-wal", "db-shm", "rgba",
    "bin", "dat", "class", "jar", "pyc",
];

/// Pack a local directory into clean Markdown bundle volumes ready for Gemini Web upload.
pub fn pack_directory(options: &PackDirOptions) -> Result<PackDirResult, WebGeminiError> {
    let raw_root = fs::canonicalize(&options.dir).map_err(|err| {
        WebGeminiError::InvalidArgument(format!(
            "无法访问目录 {}：{err}",
            options.dir.display()
        ))
    })?;
    let root = {
        let s = raw_root.to_string_lossy();
        match s.strip_prefix(r"\\?\") {
            Some(clean) => PathBuf::from(clean),
            None => raw_root,
        }
    };
    if !root.is_dir() {
        return Err(WebGeminiError::InvalidArgument(format!(
            "路径不是目录：{}",
            root.display()
        )));
    }

    let max_volume_bytes = options
        .max_volume_bytes
        .unwrap_or(DEFAULT_MAX_VOLUME_BYTES)
        .clamp(64 * 1024, 50 * 1024 * 1024);

    let (source_mode, rel_files) = discover_files(&root)?;

    let mut included: Vec<(String, String)> = Vec::new();
    let mut skipped_binary_or_large: usize = 0;
    let mut secret_hits: Vec<SecretHit> = Vec::new();
    let mut total_secret_hits: usize = 0;

    for rel in rel_files {
        let abs = root.join(&rel);
        let meta = match fs::metadata(&abs) {
            Ok(m) if m.is_file() => m,
            _ => continue,
        };
        if meta.len() > MAX_SINGLE_FILE_BYTES || has_binary_extension(&abs) {
            skipped_binary_or_large += 1;
            continue;
        }
        let bytes = match fs::read(&abs) {
            Ok(b) => b,
            Err(_) => {
                skipped_binary_or_large += 1;
                continue;
            }
        };
        if looks_binary(&bytes) {
            skipped_binary_or_large += 1;
            continue;
        }
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => {
                skipped_binary_or_large += 1;
                continue;
            }
        };
        let rel_norm = rel.replace('\\', "/");
        total_secret_hits += scan_secrets(&rel_norm, &text, &mut secret_hits);
        included.push((rel_norm, text));
    }

    if total_secret_hits > 0 && !options.allow_secrets {
        return Err(WebGeminiError::SecretsDetected {
            total: total_secret_hits,
            hits: secret_hits,
        });
    }
    if included.is_empty() {
        return Err(WebGeminiError::InvalidArgument(format!(
            "目录 {} 内没有可打包的文本源码文件（已跳过 {skipped_binary_or_large} 个二进制/超大文件）",
            root.display()
        )));
    }

    let out_dir = match &options.out_dir {
        Some(dir) => dir.clone(),
        None => default_bundle_dir(),
    };
    fs::create_dir_all(&out_dir).map_err(|err| WebGeminiError::IoError {
        detail: format!("创建打包输出目录 {} 失败：{err}", out_dir.display()),
    })?;

    // Partition into <= MAX_UPLOAD_FILES volumes respecting max_volume_bytes.
    let mut volumes_content: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut total_source_bytes: usize = 0;

    for (rel, text) in &included {
        let lang = fence_lang(rel);
        let chunk = format!("## FILE: `{rel}`\n\n```{lang}\n{text}\n```\n\n");
        total_source_bytes += text.len();

        if !current.is_empty()
            && current.len() + chunk.len() > max_volume_bytes
            && volumes_content.len() + 1 < MAX_UPLOAD_FILES
        {
            volumes_content.push(std::mem::take(&mut current));
        }
        current.push_str(&chunk);
    }
    if !current.is_empty() {
        volumes_content.push(current);
    }

    let dir_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_token)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "repo".to_string());

    let mut bundle_paths = Vec::with_capacity(volumes_content.len());
    let mut total_bundle_bytes = 0usize;
    let total_vols = volumes_content.len();

    for (idx, body) in volumes_content.into_iter().enumerate() {
        let header = format!(
            "# Codebase Bundle: {dir_name} (Part {}/{total_vols})\n\nRoot: `{}`\nFiles in total: {}\n\n---\n\n",
            idx + 1,
            root.display(),
            included.len()
        );
        let full = format!("{header}{body}");
        if full.len() as u64 > MAX_GEMINI_FILE_BYTES {
            return Err(WebGeminiError::InvalidArgument(format!(
                "打包后第 {}/{total_vols} 卷达到 {} 字节，超过 Gemini 单文件 100 MB 上限；请缩小 --dir 范围或分批上传",
                idx + 1,
                full.len()
            )));
        }
        let file_name = format!("{dir_name}-bundle-{:02}-of-{:02}.md", idx + 1, total_vols);
        let path = out_dir.join(file_name);
        fs::write(&path, full.as_bytes()).map_err(|err| WebGeminiError::IoError {
            detail: format!("写入打包文件 {} 失败：{err}", path.display()),
        })?;
        total_bundle_bytes += full.len();
        bundle_paths.push(path);
    }

    Ok(PackDirResult {
        root_dir: root,
        out_dir,
        source_mode,
        included_files: included.len(),
        skipped_files: skipped_binary_or_large,
        total_source_bytes,
        total_bundle_bytes,
        bundle_paths,
        secret_hits,
    })
}

/// Scan arbitrary standalone upload files for secrets unless allowed.
pub fn scan_standalone_files(files: &[PathBuf]) -> Result<(usize, Vec<SecretHit>), WebGeminiError> {
    let mut hits = Vec::new();
    let mut total = 0usize;
    for path in files {
        let meta = fs::metadata(path).map_err(|err| {
            WebGeminiError::InvalidArgument(format!("无法访问附件 {}：{err}", path.display()))
        })?;
        if !meta.is_file() {
            return Err(WebGeminiError::InvalidArgument(format!(
                "附件不是普通文件：{}",
                path.display()
            )));
        }
        if meta.len() > MAX_GEMINI_FILE_BYTES {
            return Err(WebGeminiError::InvalidArgument(format!(
                "附件超过 Gemini 网页端单文件 100 MB 上限：{}",
                path.display()
            )));
        }
        if meta.len() <= MAX_SINGLE_FILE_BYTES && !has_binary_extension(path) {
            if let Ok(bytes) = fs::read(path) {
                if !looks_binary(&bytes) {
                    if let Ok(text) = String::from_utf8(bytes) {
                        total += scan_secrets(&path.display().to_string(), &text, &mut hits);
                    }
                }
            }
        }
    }
    Ok((total, hits))
}

fn discover_files(root: &Path) -> Result<(String, Vec<String>), WebGeminiError> {
    // Prefer `git ls-files` inside Git repos to reuse native `.gitignore` rules (anti-handroll).
    if let Some(git_files) = try_git_ls_files(root) {
        return Ok(("git-ls-files".to_string(), git_files));
    }
    let mut files = BTreeSet::new();
    walk_dir(root, root, &mut files);
    Ok(("fs-walk".to_string(), files.into_iter().collect()))
}

fn try_git_ls_files(root: &Path) -> Option<Vec<String>> {
    let mut cmd = Command::new("git");
    cmd.args(["ls-files", "--cached", "--others", "--exclude-standard", "-z"])
        .current_dir(root);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let mut items: Vec<String> = output
        .stdout
        .split(|b| *b == 0)
        .filter(|slice| !slice.is_empty())
        .filter_map(|slice| std::str::from_utf8(slice).ok())
        .filter(|rel| !is_ignored_rel_path(rel))
        .map(str::to_string)
        .collect();
    items.sort();
    items.dedup();
    Some(items)
}

fn walk_dir(root: &Path, current: &Path, out: &mut BTreeSet<String>) {
    let entries = match fs::read_dir(current) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if IGNORED_DIRS.iter().any(|d| *d == name_str) {
                continue;
            }
            walk_dir(root, &path, out);
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if !is_ignored_rel_path(&rel_str) {
                    out.insert(rel_str);
                }
            }
        }
    }
}

fn is_ignored_rel_path(rel: &str) -> bool {
    rel.split(['/', '\\'])
        .any(|seg| IGNORED_DIRS.iter().any(|d| *d == seg))
}

fn has_binary_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|ext| BINARY_EXTENSIONS.iter().any(|b| *b == ext))
}

fn looks_binary(bytes: &[u8]) -> bool {
    let sample_len = bytes.len().min(8192);
    bytes[..sample_len].contains(&0)
}

/// High-confidence secret detector (prevents accidental credential leakage to cloud web chat).
/// Returns total hit count while storing up to `MAX_SECRET_SAMPLE_HITS` samples in `hits`.
pub fn scan_secrets(file_label: &str, content: &str, hits: &mut Vec<SecretHit>) -> usize {
    let mut count = 0usize;
    for (idx, line) in content.lines().enumerate() {
        if let Some(kind) = detect_secret_in_line(line) {
            count += 1;
            if hits.len() < MAX_SECRET_SAMPLE_HITS {
                hits.push(SecretHit {
                    file: file_label.to_string(),
                    line: idx + 1,
                    kind: kind.to_string(),
                });
            }
        }
    }
    count
}

fn detect_secret_in_line(line: &str) -> Option<&'static str> {
    let trimmed = line.trim();
    if trimmed.starts_with("-----BEGIN ") && trimmed.ends_with("PRIVATE KEY-----") {
        return Some("private_key_pem");
    }
    if has_prefixed_token(line, "AIza", 35) {
        return Some("google_api_key");
    }
    if has_prefixed_token(line, "ghp_", 36)
        || has_prefixed_token(line, "gho_", 36)
        || has_prefixed_token(line, "github_pat_", 30)
    {
        return Some("github_token");
    }
    if has_prefixed_token(line, "sk-proj-", 32)
        || has_prefixed_token(line, "sk-ant-", 32)
        || has_prefixed_token(line, "sk-", 40)
    {
        return Some("api_secret_key");
    }
    if has_prefixed_token(line, "AKIA", 20) {
        return Some("aws_access_key");
    }
    if has_prefixed_token(line, "xoxb-", 24) || has_prefixed_token(line, "xoxp-", 24) {
        return Some("slack_token");
    }
    if has_cookie_assignment(line, "SAPISID=", 16)
        || has_cookie_assignment(line, "__Secure-1PSID=", 16)
    {
        return Some("google_session_cookie");
    }
    None
}

fn has_cookie_assignment(line: &str, prefix: &str, min_val_len: usize) -> bool {
    let mut start = 0;
    while let Some(pos) = line[start..].find(prefix) {
        let val_start = start + pos + prefix.len();
        let val_len = line[val_start..]
            .bytes()
            .take_while(|b| !matches!(b, b';' | b'"' | b'\'' | b' ' | b'\t' | b'\r' | b'\n'))
            .count();
        if val_len >= min_val_len {
            return true;
        }
        start = val_start;
    }
    false
}

fn has_prefixed_token(line: &str, prefix: &str, min_total_len: usize) -> bool {
    let mut start = 0;
    while let Some(pos) = line[start..].find(prefix) {
        let abs = start + pos;
        let prev_ok = abs == 0
            || !line.as_bytes()[abs - 1].is_ascii_alphanumeric()
                && line.as_bytes()[abs - 1] != b'_';
        if prev_ok {
            let tail = &line[abs..];
            let token_len = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                .count();
            if token_len >= min_total_len {
                return true;
            }
        }
        start = abs + prefix.len();
    }
    false
}

fn fence_lang(rel: &str) -> &'static str {
    match Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "py" => "python",
        "go" => "go",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" => "css",
        "md" => "markdown",
        "sh" | "bash" => "bash",
        "ps1" => "powershell",
        "sql" => "sql",
        "cpp" | "cc" | "cxx" | "hpp" | "h" => "cpp",
        _ => "",
    }
}

fn default_bundle_dir() -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let short_id = &uuid::Uuid::new_v4().to_string()[..8];
    env::temp_dir()
        .join("AgentWatcher")
        .join("web-gemini")
        .join("bundles")
        .join(format!("pack-{ts}-{short_id}"))
}

fn sanitize_token(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_secrets_and_ignores_normal_code() {
        let mut hits = Vec::new();
        let safe = "let api_key_name = \"AIza_short\";\nlet sk = \"sk-example\";\n";
        scan_secrets("safe.rs", safe, &mut hits);
        assert!(hits.is_empty(), "short placeholder must not trigger: {hits:?}");

        let fake_google = format!("key = \"{}{}\"", "AIzaSy", "1234567890abcdef1234567890abcdef1");
        scan_secrets("leak.env", &fake_google, &mut hits);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, "google_api_key");
        assert_eq!(hits[0].line, 1);
    }

    #[test]
    fn packs_temp_dir_and_blocks_secrets_by_default() {
        let dir = env::temp_dir().join(format!("aw-pack-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
        let fake_secret = format!("TOKEN={}{}\n", "ghp_", "0123456789abcdef0123456789abcdef0123");
        fs::write(dir.join(".env"), fake_secret).unwrap();

        let blocked = pack_directory(&PackDirOptions {
            dir: dir.clone(),
            out_dir: None,
            max_volume_bytes: None,
            allow_secrets: false,
        });
        assert!(matches!(blocked, Err(WebGeminiError::SecretsDetected { .. })));

        let allowed = pack_directory(&PackDirOptions {
            dir: dir.clone(),
            out_dir: Some(dir.join("_out")),
            max_volume_bytes: None,
            allow_secrets: true,
        })
        .expect("allow_secrets overrides block");
        assert_eq!(allowed.included_files, 2);
        assert_eq!(allowed.bundle_paths.len(), 1);
        assert!(allowed.bundle_paths[0].is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
