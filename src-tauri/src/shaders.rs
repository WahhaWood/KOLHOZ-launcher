//! Shader packs of the KOLHOZ instance on Fabric: Iris reads the `.zip` files (or folders) of the
//! instance's `shaderpacks/`, and which one is on is `shaderPack` with `enableShaders` in its
//! `config/iris.properties` (one at most). The catalog is Modrinth's (`modrinth.rs`); packs added
//! from a file are listed the same way.
use crate::config;
use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Serialize, Default)]
pub struct Shader {
    /// The Modrinth project for a catalog entry; for a pack in the folder, its file name.
    pub id: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub authors: Vec<String>,
    pub icon: Option<String>,
    pub screenshots: Vec<String>,
    pub categories: Vec<String>,
    pub downloads: u64,
    pub version: String,
    pub size: u64,
    pub page: String,
    pub license: String,
    /// A pack in the instance's folder, not a catalog entry.
    pub local: bool,
    /// The Modrinth project slug, when the file came from Modrinth.
    pub modrinth: Option<String>,
    /// Its file in the pack folder when installed.
    pub file: Option<String>,
    pub installed_version: Option<String>,
    pub enabled: bool,
    /// A mod the pack put in the game, not the player's own.
    pub pack: bool,
}

/// The KOLHOZ instance: its name and the game folder Fabric plays in (`fabric::setup`).
pub fn instance() -> Result<(String, PathBuf), String> {
    let name = config::pack().instance;
    let home = crate::fabric::instance_dir(&crate::fabric::root(), &name);
    Ok((name, home))
}

/// The instance's folder for packs of `kind` ("shader" or "resource"), made if missing.
pub fn pack_dir(kind: &str) -> Result<PathBuf, String> {
    let dir = instance()?.1.join(if kind == "shader" { "shaderpacks" } else { "resourcepacks" });
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The packs in a folder: `.zip` files and folders, by name.
pub fn pack_files(dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir() || e.file_name().to_string_lossy().to_lowercase().ends_with(".zip"))
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .filter(|n| !n.starts_with('.'))
        .collect();
    files.sort_by_key(|n| n.to_lowercase());
    files
}

/// A file name shown as a title: without `.zip`, `_` as spaces.
pub fn title(file: &str) -> String {
    let stem = file.strip_suffix(".zip").or_else(|| file.strip_suffix(".ZIP")).unwrap_or(file);
    stem.replace('_', " ")
}

fn iris_path() -> Result<PathBuf, String> {
    Ok(instance()?.1.join("config/iris.properties"))
}

/// The pack Iris has on, if shaders are on at all.
fn enabled_pack() -> Option<String> {
    let text = std::fs::read_to_string(iris_path().ok()?).ok()?;
    let value = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('=').map(|v| v.trim().to_string()));
    (value("enableShaders").as_deref() == Some("true")).then(|| value("shaderPack")).flatten().filter(|p| !p.is_empty())
}

/// The packs in `shaderpacks/`, the one on first.
pub fn list() -> Result<Vec<Shader>, String> {
    let on = enabled_pack();
    let from_modrinth = crate::modrinth::origins("shader");
    let mut out: Vec<Shader> = pack_files(&pack_dir("shader")?)
        .into_iter()
        .map(|file| Shader {
            id: file.clone(),
            name: title(&file),
            enabled: on.as_deref() == Some(file.as_str()),
            page: from_modrinth.get(&file).map(|slug| crate::modrinth::page("shader", slug)).unwrap_or_default(),
            modrinth: from_modrinth.get(&file).cloned(),
            file: Some(file),
            local: true,
            ..Default::default()
        })
        .collect();
    out.sort_by_key(|s| !s.enabled);
    Ok(out)
}

/// Turns this pack on (the one that was on goes off), or with `None` plays without shaders: rewrites
/// the two keys in `iris.properties` and keeps the rest of Iris's settings.
pub fn set(file: Option<&str>) -> Result<(), String> {
    let path = iris_path()?;
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = old
        .lines()
        .filter(|l| {
            let key = l.split('=').next().unwrap_or_default().trim();
            key != "shaderPack" && key != "enableShaders"
        })
        .map(String::from)
        .collect();
    if let Some(file) = file {
        lines.push(format!("shaderPack={file}"));
    }
    lines.push(format!("enableShaders={}", file.is_some()));
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&path, lines.join("\n") + "\n").map_err(|e| e.to_string())
}

/// Turns it off if it is on and deletes the file (or folder).
pub fn remove(id: &str) -> Result<(), String> {
    if enabled_pack().as_deref() == Some(id) {
        set(None)?;
    }
    remove_pack("shader", id)
}

/// Deletes a pack from the folder of `kind`.
pub fn remove_pack(kind: &str, file: &str) -> Result<(), String> {
    if !plain(file) {
        return Err("Плохое имя файла".into());
    }
    let path = pack_dir(kind)?.join(file);
    let result = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
    result.map_err(|e| e.to_string())
}

/// Copies a shader pack file (`.zip` in the `shaders/` format) into the instance.
pub fn add(name: &str, bytes: &[u8]) -> Result<(), String> {
    add_pack("shader", name, bytes).map(|_| ())
}

/// A file name and nothing more. `:` too: on Windows `C:x` leaves the folder and `x:y` is a stream of another file.
pub(crate) fn plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':'])
}

/// What a `.zip` holds: a shader pack (a `shaders/` folder) or a resource pack (`pack.mcmeta` at the top).
fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let names: Vec<&str> = zip.file_names().collect();
    if names.iter().any(|n| n.starts_with("shaders/")) {
        Some("shader")
    } else if names.contains(&"pack.mcmeta") {
        Some("resource")
    } else {
        None
    }
}

/// Copies a pack file into the instance as `kind` ("shader" or "resource") and gives the file's
/// name there; a pack of the other kind, or no pack at all, is refused.
pub fn add_pack(kind: &str, name: &str, bytes: &[u8]) -> Result<String, String> {
    let name = Path::new(name).file_name().and_then(|n| n.to_str()).filter(|n| plain(n)).ok_or("Нет имени файла")?;
    let shader = kind == "shader";
    if !name.to_lowercase().ends_with(".zip") {
        return Err(if shader { "Шейдеры — это файлы .zip" } else { "Ресурспаки — это файлы .zip" }.into());
    }
    match kind_of(bytes) {
        Some(k) if k == kind => {}
        Some(_) => return Err(if shader { "Это пакет ресурсов, а не шейдер" } else { "Это шейдер, а не пакет ресурсов" }.into()),
        None => return Err(if shader { "В архиве нет папки shaders/" } else { "В архиве нет pack.mcmeta" }.into()),
    }
    let dir = pack_dir(kind)?;
    let partial = dir.join(format!(".{name}.part"));
    std::fs::write(&partial, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, dir.join(name)).map_err(|e| e.to_string())?;
    Ok(name.to_string())
}

/// `pack.mcmeta` of a pack in a folder: its `pack.description` when it is plain text.
pub fn description(path: &Path) -> String {
    let mut text = String::new();
    if path.is_dir() {
        text = std::fs::read_to_string(path.join("pack.mcmeta")).unwrap_or_default();
    } else if let Ok(file) = std::fs::File::open(path) {
        if let Ok(mut zip) = zip::ZipArchive::new(file) {
            if let Ok(mut meta) = zip.by_name("pack.mcmeta") {
                let _ = meta.read_to_string(&mut text);
            }
        }
    }
    let meta: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    meta["pack"]["description"].as_str().unwrap_or_default().to_string()
}

/// The instance's `shaderpacks/` folder, made if missing.
pub fn folder() -> Result<PathBuf, String> {
    pack_dir("shader")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    pub fn zip_with(names: &[&str]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for n in names {
            out.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            out.write_all(br#"{"pack":{"description":"Test pack"}}"#).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    #[test]
    fn plain_names_stay_in_the_folder() {
        assert!(plain("pack.zip") && plain("Мой мод 1.2.jar"));
        for bad in ["", ".hidden", "../x", "a/b", "a\\b", "C:x.zip", "a.jar:stream"] {
            assert!(!plain(bad), "{bad}");
        }
    }

    #[test]
    fn tells_the_kinds_apart() {
        assert_eq!(kind_of(&zip_with(&["shaders/final.fsh"])), Some("shader"));
        assert_eq!(kind_of(&zip_with(&["pack.mcmeta", "assets/x.png"])), Some("resource"));
        assert_eq!(kind_of(&zip_with(&["readme.txt"])), None);
        assert_eq!(kind_of(b"not a zip"), None);
    }

    /// Add, turn on, switch, turn off and remove in a scratch data folder:
    /// `KOLHOZ_HOME=<dir> cargo test -- --ignored shader_round_trip`
    #[test]
    #[ignore]
    fn shader_round_trip() {
        let on = || list().unwrap().into_iter().filter(|s| s.enabled).map(|s| s.id).collect::<Vec<_>>();
        assert!(add("x.txt", b"no").is_err());
        assert!(add("res.zip", &zip_with(&["pack.mcmeta"])).is_err(), "a resource pack is not a shader");
        add("a.zip", &zip_with(&["shaders/final.fsh"])).unwrap();
        add("b.zip", &zip_with(&["shaders/final.fsh"])).unwrap();
        set(Some("a.zip")).unwrap();
        assert_eq!(on(), ["a.zip"]);
        set(Some("b.zip")).unwrap();
        assert_eq!(on(), ["b.zip"], "one pack on at a time");
        let iris = std::fs::read_to_string(iris_path().unwrap()).unwrap();
        assert_eq!(iris.matches("shaderPack=").count(), 1);
        set(None).unwrap();
        assert!(on().is_empty());
        set(Some("a.zip")).unwrap();
        remove("a.zip").unwrap();
        assert!(on().is_empty(), "removing the pack that is on turns shaders off");
        remove("b.zip").unwrap();
        assert!(list().unwrap().is_empty());
    }
}
