//! The player's own Fabric mods in the KOLHOZ game's `mods/`: from Modrinth (a version built for the pack's
//! Minecraft, with the mods it requires) or from a `.jar`. A mod turned off is `<file>.disabled`, which Fabric
//! does not load. The pack's own mods (`fabric::PLACED`) are listed too, but only `fabric::setup` changes them.
//! Which Modrinth project a file is comes from its SHA-1 (`/version_files`), so a jar dropped in the folder
//! by hand is known too.
use crate::shaders::{self, Shader};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const API: &str = "https://api.modrinth.com/v2";
const OFF: &str = ".disabled";
/// The game version the mods folder was last made ready for.
pub(crate) const GAME: &str = ".kolhoz-game";
const MAX_BYTES: u64 = 100 * 1024 * 1024;

pub fn dir() -> Result<PathBuf, String> {
    let dir = shaders::instance()?.1.join("mods");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The pack's Minecraft version: the mods are for it.
pub fn game() -> Result<String, String> {
    crate::config::pack().fabric.map(|f| f.minecraft).ok_or_else(|| "Пак не называет версию игры".into())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent("kolhoz-launcher")
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .build()
}

fn get(url: &str) -> Result<Value, String> {
    agent().get(url).call().map_err(|e| format!("Modrinth не ответил: {e}"))?.into_json().map_err(|e| e.to_string())
}

fn post(url: &str, body: Value) -> Result<Value, String> {
    agent().post(url).send_json(body).map_err(|e| format!("Modrinth не ответил: {e}"))?.into_json().map_err(|e| e.to_string())
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn sha1_of(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(Sha1::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// The files the pack put in the folder.
fn pack_files(dir: &Path) -> HashSet<String> {
    std::fs::read_to_string(dir.join(crate::fabric::PLACED)).unwrap_or_default().lines().map(String::from).collect()
}

/// The jars in the folder, on and off.
fn jars(dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && (n.ends_with(".jar") || n.ends_with(&format!(".jar{OFF}"))))
        .collect();
    files.sort();
    files
}

/// `fabric.mod.json` of a jar: its `name`, `version` and `description`.
fn mod_json(path: &Path) -> Value {
    let mut text = String::new();
    if let Ok(mut zip) = std::fs::File::open(path).map_err(|_| ()).and_then(|f| zip::ZipArchive::new(f).map_err(|_| ())) {
        if let Ok(mut entry) = zip.by_name("fabric.mod.json") {
            let _ = entry.read_to_string(&mut text);
        }
    }
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// What Modrinth said about a file (its version, or null when it does not know it) and a project, kept for
/// the launcher's run.
static VERSIONS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);
static PROJECTS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

/// Modrinth's versions of these files by SHA-1; a file it does not know is left out. Without the network,
/// nothing is known.
fn versions(hashes: &[String]) -> HashMap<String, Value> {
    let mut known = VERSIONS.lock().unwrap();
    let known = known.get_or_insert_with(HashMap::new);
    let ask: Vec<&String> = hashes.iter().filter(|h| !known.contains_key(*h)).collect();
    if !ask.is_empty() {
        if let Ok(found) = post(&format!("{API}/version_files"), json!({ "hashes": ask, "algorithm": "sha1" })) {
            for h in ask {
                known.insert(h.clone(), found.get(h).cloned().unwrap_or(Value::Null));
            }
        }
    }
    hashes.iter().filter_map(|h| known.get(h).filter(|v| !v.is_null()).map(|v| (h.clone(), v.clone()))).collect()
}

/// Modrinth's projects by id.
fn projects(ids: &[String]) -> HashMap<String, Value> {
    let mut known = PROJECTS.lock().unwrap();
    let known = known.get_or_insert_with(HashMap::new);
    let ask: Vec<&String> = ids.iter().filter(|id| !known.contains_key(*id)).collect();
    if !ask.is_empty() {
        let list = serde_json::to_string(&ask).unwrap_or_default();
        if let Ok(found) = get(&format!("{API}/projects?ids={}", crate::modrinth::enc(&list))) {
            for p in found.as_array().into_iter().flatten() {
                known.insert(text(&p["id"]), p.clone());
            }
        }
    }
    ids.iter().filter_map(|id| known.get(id).map(|p| (id.clone(), p.clone()))).collect()
}

/// A jar in the folder and what is known of it.
struct Found {
    file: String,
    pack: bool,
    hash: Option<String>,
    version: Option<Value>,
}

fn found(dir: &Path) -> Vec<Found> {
    let pack = pack_files(dir);
    let mut list: Vec<Found> = jars(dir)
        .into_iter()
        .map(|file| Found { pack: pack.contains(&file), hash: sha1_of(&dir.join(&file)), file, version: None })
        .collect();
    let hashes: Vec<String> = list.iter().filter_map(|f| f.hash.clone()).collect();
    let known = versions(&hashes);
    for f in &mut list {
        f.version = f.hash.as_ref().and_then(|h| known.get(h).cloned());
    }
    list
}

/// What the admins see in the panel when the game starts: the player's own mods in `dir` (all but the pack's), on
/// and off, as `{"id","version","enabled"}`, the id and version from `fabric.mod.json` (a jar without one: its
/// file name). Read here, without the network.
pub fn report(dir: &Path) -> Vec<Value> {
    let pack = pack_files(dir);
    let mut seen = HashSet::new();
    jars(dir)
        .into_iter()
        .filter(|f| !pack.contains(f))
        .filter_map(|file| {
            let meta = mod_json(&dir.join(&file));
            let stem = file.trim_end_matches(OFF).trim_end_matches(".jar");
            let id = report_id(meta["id"].as_str().unwrap_or(stem));
            seen.insert(id.clone()).then(|| {
                // The service takes up to 128 characters without control ones.
                let version: String = text(&meta["version"]).chars().filter(|c| !c.is_control()).take(128).collect();
                json!({ "id": id, "version": version, "enabled": !file.ends_with(OFF) })
            })
        })
        .collect()
}

/// An id the service takes: lowercase letters, digits, `_` and `-`, at most 64.
fn report_id(raw: &str) -> String {
    let id: String = raw.to_lowercase().chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' { c } else { '-' }).take(64).collect();
    if id.is_empty() { "-".into() } else { id }
}

/// Modrinth project id → the file it is in the folder (the pack's mods too).
pub fn installed() -> HashMap<String, String> {
    let Ok(dir) = dir() else { return HashMap::new() };
    found(&dir).into_iter().filter_map(|f| Some((text(&f.version?["project_id"]), f.file))).collect()
}

/// The folder's mods: the player's own first, then the pack's.
pub fn list() -> Result<Vec<Shader>, String> {
    let dir = dir()?;
    let game = game().unwrap_or_default();
    let list = found(&dir);
    let ids: Vec<String> = list.iter().filter_map(|f| f.version.as_ref().map(|v| text(&v["project_id"]))).collect();
    let info = projects(&ids);
    let mut out: Vec<Shader> = list
        .into_iter()
        .map(|f| {
            let meta = mod_json(&dir.join(&f.file));
            let project = f.version.as_ref().and_then(|v| info.get(&text(&v["project_id"])));
            let slug = project.map(|p| text(&p["slug"]));
            let for_game = f.version.as_ref().map_or(true, |v| v["game_versions"].as_array().is_some_and(|g| g.iter().any(|x| *x == game)));
            let name = project.map(|p| text(&p["title"])).filter(|t| !t.is_empty()).or_else(|| meta["name"].as_str().map(String::from));
            Shader {
                id: f.file.clone(),
                name: name.unwrap_or_else(|| f.file.trim_end_matches(OFF).trim_end_matches(".jar").to_string()),
                summary: project.map(|p| text(&p["description"])).unwrap_or_else(|| text(&meta["description"])),
                description: project.map(|p| text(&p["description"])).unwrap_or_else(|| text(&meta["description"])),
                authors: meta["authors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|a| a.as_str().or_else(|| a["name"].as_str()).map(String::from))
                    .collect(),
                icon: project.and_then(|p| p["icon_url"].as_str().map(String::from)),
                categories: [f.pack.then(|| "в сборке KOLHOZ".to_string()), (!for_game).then(|| format!("не для {game}"))]
                    .into_iter()
                    .flatten()
                    .collect(),
                version: text(&meta["version"]),
                page: slug.as_ref().map(|s| format!("https://modrinth.com/mod/{s}")).unwrap_or_default(),
                modrinth: slug,
                enabled: !f.file.ends_with(OFF),
                pack: f.pack,
                local: true,
                file: Some(f.file),
                ..Default::default()
            }
        })
        .collect();
    out.sort_by_key(|s| s.pack);
    Ok(out)
}

/// The newest version of a project for Fabric and `game`: a release if there is one.
fn newest(project: &str, game: &str) -> Result<Value, String> {
    let url = format!(
        "{API}/project/{}/version?loaders={}&game_versions={}",
        crate::modrinth::enc(project),
        crate::modrinth::enc(r#"["fabric"]"#),
        crate::modrinth::enc(&json!([game]).to_string())
    );
    let list = get(&url)?;
    let list = list.as_array().cloned().unwrap_or_default();
    list.iter().find(|v| v["version_type"] == "release").or(list.first()).cloned().ok_or_else(|| format!("Нет версии под Fabric {game}"))
}

fn jar_of(version: &Value) -> Option<Value> {
    let files = version["files"].as_array()?;
    files.iter().find(|f| f["primary"] == true).or(files.first()).filter(|f| text(&f["filename"]).ends_with(".jar")).cloned()
}

/// Downloads a version's jar into the folder, checked against its SHA-512; gives its file name.
fn download(dir: &Path, version: &Value) -> Result<String, String> {
    let file = jar_of(version).ok_or("У версии нет файла .jar")?;
    let name = text(&file["filename"]);
    if !shaders::plain(&name) || file["size"].as_u64().unwrap_or(0) > MAX_BYTES {
        return Err(format!("Файл {name} не подходит"));
    }
    let mut bytes = Vec::new();
    agent()
        .get(&text(&file["url"]))
        .call()
        .map_err(|e| format!("Modrinth не ответил: {e}"))?
        .into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Загрузка прервалась: {e}"))?;
    let got: String = sha2::Sha512::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if !text(&file["hashes"]["sha512"]).eq_ignore_ascii_case(&got) {
        return Err(format!("Контрольная сумма {name} не сошлась, установка отменена"));
    }
    write(dir, &name, &bytes)?;
    Ok(name)
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    let partial = dir.join(format!(".{name}.part"));
    std::fs::write(&partial, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, dir.join(name)).map_err(|e| e.to_string())
}

/// Installs a Modrinth project with every mod it requires that the folder does not have yet. Nothing is
/// downloaded until all of them have a version for the game, and none is one the others refuse.
pub fn install(project: &str) -> Result<(), String> {
    if project.is_empty() || !project.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("Неверный проект".into());
    }
    let (dir, game) = (dir()?, game()?);
    let have = installed();
    let mut queue = vec![project.to_string()];
    let mut picked: Vec<Value> = Vec::new();
    let mut seen = HashSet::new();
    while let Some(p) = queue.pop() {
        if !seen.insert(p.clone()) {
            continue;
        }
        let version = newest(&p, &game).map_err(|e| if picked.is_empty() { e } else { format!("Нужный мод {p}: {e}") })?;
        let id = text(&version["project_id"]);
        if have.contains_key(&id) || picked.iter().any(|v| v["project_id"] == id) {
            if picked.is_empty() {
                return Err("Этот мод уже стоит".into());
            }
            continue;
        }
        for dep in version["dependencies"].as_array().into_iter().flatten() {
            let dep_id = match dep["project_id"].as_str() {
                Some(id) => id.to_string(),
                None => match dep["version_id"].as_str() {
                    Some(v) => text(&get(&format!("{API}/version/{v}"))?["project_id"]),
                    None => continue,
                },
            };
            match dep["dependency_type"].as_str() {
                Some("required") => queue.push(dep_id),
                Some("incompatible") => {
                    if let Some(file) = have.get(&dep_id) {
                        return Err(format!("Не совместим с {file}"));
                    }
                }
                _ => {}
            }
        }
        picked.push(version);
    }
    for version in &picked {
        download(&dir, version)?;
    }
    Ok(())
}

/// Turns one of the player's mods on or off.
pub fn set(file: &str, on: bool) -> Result<(), String> {
    let dir = own(file)?;
    let base = file.trim_end_matches(OFF);
    let (from, to) = if on { (format!("{base}{OFF}"), base.to_string()) } else { (base.to_string(), format!("{base}{OFF}")) };
    if dir.join(&to).exists() {
        return Ok(());
    }
    std::fs::rename(dir.join(from), dir.join(to)).map_err(|e| e.to_string())
}

pub fn remove(file: &str) -> Result<(), String> {
    std::fs::remove_file(own(file)?.join(file)).map_err(|e| e.to_string())
}

/// The folder, when `file` is one of the player's mods there.
fn own(file: &str) -> Result<PathBuf, String> {
    let dir = dir()?;
    if !shaders::plain(file) || pack_files(&dir).contains(file) {
        return Err("Моды сборки KOLHOZ меняет только лаунчер".into());
    }
    Ok(dir)
}

/// A Fabric mod the player picked.
pub fn add(name: &str, bytes: &[u8]) -> Result<(), String> {
    let name = Path::new(name).file_name().and_then(|n| n.to_str()).filter(|n| shaders::plain(n)).ok_or("Нет имени файла")?;
    if !name.ends_with(".jar") {
        return Err("Моды — это файлы .jar".into());
    }
    let zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| "Файл не похож на мод")?;
    if !zip.file_names().any(|n| n == "fabric.mod.json") {
        return Err("Это не мод для Fabric".into());
    }
    let dir = dir()?;
    if pack_files(&dir).contains(name) {
        return Err("Такой файл уже есть в сборке".into());
    }
    write(&dir, name, bytes)
}

pub fn folder() -> Result<PathBuf, String> {
    dir()
}

/// After the pack moved to another Minecraft: each of the player's mods Modrinth has a version of for the new
/// game is replaced by it; one it knows and has none for is turned off, so the game still starts. A mod
/// Modrinth does not know is left as it is. Gives the names of the mods turned off.
pub fn follow_game(dir: &Path, game: &str) -> Vec<String> {
    let marker = dir.join(GAME);
    let before = std::fs::read_to_string(&marker).unwrap_or_default();
    if before.trim() == game {
        return Vec::new();
    }
    let own: Vec<Found> = found(dir).into_iter().filter(|f| !f.pack && !f.file.ends_with(OFF) && f.version.is_some()).collect();
    if !before.is_empty() && !own.is_empty() {
        let hashes: Vec<String> = own.iter().filter_map(|f| f.hash.clone()).collect();
        let body = json!({ "hashes": hashes, "algorithm": "sha1", "loaders": ["fabric"], "game_versions": [game] });
        let Ok(newer) = post(&format!("{API}/version_files/update"), body) else {
            // Offline: try again at the next start.
            return Vec::new();
        };
        let mut off = Vec::new();
        for f in own {
            let next = f.hash.as_ref().and_then(|h| newer.get(h)).filter(|v| v.is_object());
            let for_game = |v: &Value| v["game_versions"].as_array().is_some_and(|g| g.iter().any(|x| x == game));
            match next {
                Some(v) if for_game(v) => {
                    if v["id"] != f.version.as_ref().unwrap()["id"] && download(dir, v).is_ok_and(|n| n != f.file) {
                        let _ = std::fs::remove_file(dir.join(&f.file));
                    }
                }
                _ if f.version.as_ref().is_some_and(for_game) => {}
                _ => {
                    let _ = std::fs::rename(dir.join(&f.file), dir.join(format!("{}{OFF}", f.file)));
                    off.push(f.file);
                }
            }
        }
        let _ = std::fs::write(&marker, game);
        return off;
    }
    let _ = std::fs::write(&marker, game);
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(path: &Path, mod_json: Option<&str>) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        if let Some(text) = mod_json {
            zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn the_report_has_the_player_s_own_mods() {
        let dir = std::env::temp_dir().join(format!("kolhoz-mods-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::fabric::PLACED), "sodium.jar\n").unwrap();
        jar(&dir.join("sodium.jar"), Some(r#"{"id":"sodium","version":"0.9.4"}"#));
        jar(&dir.join("xray.jar"), Some(r#"{"id":"xray","version":"1.2"}"#));
        jar(&dir.join("xray-copy.jar"), Some(r#"{"id":"xray","version":"1.1"}"#));
        jar(&dir.join("Zoom Mod.jar.disabled"), None);
        // By file name (`Z` before `x`); the second jar of one mod is left out.
        assert_eq!(report(&dir), vec![
            json!({ "id": "zoom-mod", "version": "", "enabled": false }),
            json!({ "id": "xray", "version": "1.1", "enabled": true }),
        ]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Search, install with dependencies, turn off, remove: from the live Modrinth, in a data folder that has
    /// the KOLHOZ instance (as `shaders::tests::shader_round_trip`):
    /// `KOLHOZ_HOME=<dir> cargo test -- --ignored mod_round_trip`
    #[test]
    #[ignore]
    fn mod_round_trip() {
        let found = crate::modrinth::search("mod", "lambdynamiclights", 0).unwrap();
        let slug = found.iter().find(|s| s.id == "lambdynamiclights").expect("on Modrinth").id.clone();
        install(&slug).unwrap();
        assert!(install(&slug).is_err(), "twice");
        let file = installed().get(&text(&newest(&slug, &game().unwrap()).unwrap()["project_id"])).cloned().expect("in the folder");
        assert!(list().unwrap().iter().any(|m| m.file.as_deref() == Some(&file) && m.enabled && !m.pack));
        set(&file, false).unwrap();
        let off = format!("{file}{OFF}");
        assert!(list().unwrap().iter().any(|m| m.file.as_deref() == Some(&off) && !m.enabled));
        remove(&off).unwrap();
        assert!(!installed().values().any(|f| *f == file || *f == off));
        assert!(remove("../x").is_err());
    }

    /// A mod for the old game is replaced by its build for the new one, a mod without one is turned off, the
    /// pack's Fabric API is not downloaded again: `KOLHOZ_HOME=<dir> cargo test -- --ignored follows_the_game`
    #[test]
    #[ignore]
    fn follows_the_game() {
        let (dir, game) = (dir().unwrap(), game().unwrap());
        let api = download(&dir, &newest("fabric-api", &game).unwrap()).unwrap();
        std::fs::write(dir.join(crate::fabric::PLACED), &api).unwrap();
        let old = download(&dir, &newest("dynamic-fps", "26.3").unwrap()).unwrap();
        let stuck = download(&dir, &newest("krypton", "26.3").unwrap()).unwrap();
        std::fs::write(dir.join(GAME), "26.3").unwrap();
        assert_eq!(follow_game(&dir, &game), vec![stuck.clone()]);
        let files = jars(&dir);
        assert!(!files.contains(&old) && files.contains(&format!("{stuck}{OFF}")), "{files:?}");
        assert!(list().unwrap().iter().any(|m| m.modrinth.as_deref() == Some("dynamic-fps") && m.enabled && m.categories.is_empty()));
        assert!(list().unwrap().iter().any(|m| m.pack && m.file.as_deref() == Some(&api)));
        install("lambdynamiclights").unwrap();
        assert_eq!(jars(&dir).iter().filter(|f| f.starts_with("fabric-api")).count(), 1);
        for f in jars(&dir) {
            if f != api {
                remove(&f).unwrap();
            }
        }
    }
}
