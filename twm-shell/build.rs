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

const BUILTIN_CATALOG: &[(&str, &str, &str)] = &[
    ("Foot Terminal", "foot", "Fast, lightweight Wayland terminal emulator"),
    ("Zen Browser", "zen-browser", "Focused and extensible modern web browser"),
    ("Files", "nautilus", "File manager and directory browser"),
    ("Krita", "krita", "Digital painting and creative sketching studio"),
    ("Steam", "steam", "Gaming platform and Proton runner"),
    ("PineconeMC", "pineconemc", "Voxel game sandbox client"),
    ("Htop", "foot -e htop", "Interactive system process viewer"),
];

fn clean_exec_field(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !(tok.starts_with('%') && tok.len() == 2))
        .collect::<Vec<_>>()
        .join(" ")
}

fn scan_desktop_dir(dir: &Path, seen: &mut HashSet<String>, out: &mut Vec<Entry>) {
    if !dir.is_dir() {
        return;
    }
    println!("cargo:rerun-if-changed={}", dir.display());

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("desktop"))
        .collect();
    paths.sort();

    for path in paths {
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
                    _ => {}
                }
            }
        }
        if no_display || hidden || (!entry_type.is_empty() && entry_type != "Application") {
            continue;
        }
        if let (Some(name), Some(exec)) = (name, exec) {
            if exec.is_empty() || !seen.insert(name.to_ascii_lowercase()) {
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

fn main() {
    println!("cargo:rerun-if-env-changed=HOME");

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for &(name, exec, desc) in BUILTIN_CATALOG {
        seen.insert(name.to_ascii_lowercase());
        out.push(Entry {
            name: name.to_string(),
            exec: exec.to_string(),
            description: desc.to_string(),
            search_blob: format!(
                "{} {} {}",
                name.to_ascii_lowercase(),
                exec.to_ascii_lowercase(),
                desc.to_ascii_lowercase()
            ),
        });
    }

    if let Ok(home) = env::var("HOME") {
        scan_desktop_dir(
            &Path::new(&home).join(".local/share/applications"),
            &mut seen,
            &mut out,
        );
    }
    scan_desktop_dir(Path::new("/usr/local/share/applications"), &mut seen, &mut out);
    scan_desktop_dir(Path::new("/usr/share/applications"), &mut seen, &mut out);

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
