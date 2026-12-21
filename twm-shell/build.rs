use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

struct Entry {
    name: String,
    exec: String,
    description: String,
    search_blob: String,
}

fn clean_exec_field(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| {
            !(tok.len() == 2
                && tok.starts_with('%')
                && matches!(
                    tok.as_bytes()[1],
                    b'f' | b'F'
                        | b'u'
                        | b'U'
                        | b'd'
                        | b'D'
                        | b'n'
                        | b'N'
                        | b'i'
                        | b'c'
                        | b'k'
                        | b'v'
                        | b'm'
                ))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect_desktop_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_desktop_files(root, &path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            // XDG desktop-file-id: relative path with '/' replaced by '-'.
            let id = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("-");
            out.push((id, path));
        }
    }
}

fn scan_desktop_dir(
    dir: &Path,
    seen_ids: &mut HashSet<String>,
    seen_entries: &mut HashSet<(String, String)>,
    out: &mut Vec<Entry>,
) {
    if !dir.is_dir() {
        return;
    }

    let mut files = Vec::new();
    collect_desktop_files(dir, dir, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    for (desktop_id, path) in files {
        // Higher-priority directory entries win, including Hidden=true / NoDisplay=true overrides.
        if !seen_ids.insert(desktop_id) {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let mut in_entry = false;
        let mut name = None;
        let mut exec = None;
        let mut comment = None;
        let mut keywords = None;
        let mut no_display = false;
        let mut hidden = false;
        let mut terminal = false;
        let mut entry_type = String::new();

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_entry = trimmed == "[Desktop Entry]";
                continue;
            }
            if !in_entry || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                match k.trim() {
                    "Type" => entry_type = v.trim().to_string(),
                    "Name" if name.is_none() => name = Some(v.trim().to_string()),
                    "Exec" if exec.is_none() => exec = Some(clean_exec_field(v.trim())),
                    "Comment" if comment.is_none() => comment = Some(v.trim().to_string()),
                    "Keywords" if keywords.is_none() => keywords = Some(v.trim().to_string()),
                    "NoDisplay" => no_display = v.trim().eq_ignore_ascii_case("true"),
                    "Hidden" => hidden = v.trim().eq_ignore_ascii_case("true"),
                    "Terminal" => terminal = v.trim().eq_ignore_ascii_case("true"),
                    _ => {}
                }
            }
        }
        if no_display || hidden || (!entry_type.is_empty() && entry_type != "Application") {
            continue;
        }
        if let (Some(name), Some(mut exec)) = (name, exec) {
            if exec.is_empty() {
                continue;
            }
            if terminal {
                exec = format!("foot -e {exec}");
            }
            if !seen_entries.insert((name.to_ascii_lowercase(), exec.clone())) {
                continue;
            }
            let description = comment.unwrap_or_else(|| exec.clone());
            let kw = keywords.unwrap_or_default();
            let search_blob = format!(
                "{} {} {} {}",
                name.to_ascii_lowercase(),
                exec.to_ascii_lowercase(),
                description.to_ascii_lowercase(),
                kw.to_ascii_lowercase()
            );
            out.push(Entry {
                name,
                exec,
                description,
                search_blob,
            });
        }
    }
}

fn desktop_app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            dirs.push(p);
        }
    };

    let home = env::var("HOME").ok().filter(|s| !s.is_empty());

    // 1. $XDG_DATA_HOME/applications (default: $HOME/.local/share/applications)
    if let Ok(xdg_home) = env::var("XDG_DATA_HOME") {
        let trimmed = xdg_home.trim();
        if !trimmed.is_empty() {
            push_unique(Path::new(trimmed).join("applications"));
        }
    } else if let Some(ref home) = home {
        push_unique(Path::new(home).join(".local/share/applications"));
    }

    // 2. $XDG_DATA_DIRS/*/applications (default: /usr/local/share:/usr/share)
    match env::var("XDG_DATA_DIRS") {
        Ok(val) if !val.trim().is_empty() => {
            for part in val.split(':') {
                let p = part.trim();
                if !p.is_empty() {
                    push_unique(Path::new(p).join("applications"));
                }
            }
        }
        _ => {
            push_unique(PathBuf::from("/usr/local/share/applications"));
            push_unique(PathBuf::from("/usr/share/applications"));
        }
    }

    // 3. Common Flatpak and Snap export dirs (in case XDG_DATA_DIRS omits them).
    if let Some(ref home) = home {
        push_unique(Path::new(home).join(".local/share/flatpak/exports/share/applications"));
    }
    push_unique(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    push_unique(PathBuf::from("/var/lib/snapd/desktop/applications"));

    dirs
}

fn main() {
    println!("cargo:rerun-if-env-changed=HOME");
    println!("cargo:rerun-if-env-changed=XDG_DATA_HOME");
    println!("cargo:rerun-if-env-changed=XDG_DATA_DIRS");

    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_entries = HashSet::new();

    for dir in desktop_app_dirs() {
        scan_desktop_dir(&dir, &mut seen_ids, &mut seen_entries, &mut out);
    }

    let mut code = String::from("// Auto-generated at compile time by build.rs. Do not edit.\n");
    code.push_str("pub const STATIC_APP_CATALOG: &[AppEntry] = &[\n");
    for entry in &out {
        code.push_str(&format!(
            "    AppEntry {{ name: {:?}, exec: {:?}, description: {:?}, search_blob: {:?} }},\n",
            entry.name, entry.exec, entry.description, entry.search_blob
        ));
    }
    code.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    fs::write(out_dir.join("app_catalog.rs"), code).expect("failed to write app_catalog.rs");
}
