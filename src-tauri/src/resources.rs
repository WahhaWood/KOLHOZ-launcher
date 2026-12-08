//! Resource packs of the WCraft instance on Fabric: the `.zip` files and folders of its
//! `resourcepacks/`, turned on and off in the game's `options.txt` (`resourcePacks`, several can be
//! on; the last one is on top, so a pack turned on goes there), added from a file or from Modrinth
//! (`modrinth.rs`).
use crate::shaders::{self, Shader};
use std::path::PathBuf;

const KEY: &str = "resourcePacks:";

fn options_path() -> Result<PathBuf, String> {
    Ok(shaders::instance()?.1.join("options.txt"))
}

/// The game's list of packs that are on (`vanilla`, `fabric`, `file/<name>`…), bottom first.
fn packs_on() -> Vec<String> {
    let text = options_path().ok().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines()
        .find_map(|l| l.strip_prefix(KEY))
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_else(|| vec!["vanilla".to_string()])
}

/// Writes the list back, keeping every other line of `options.txt` (the game fills in what is missing).
fn save_packs_on(packs: &[String]) -> Result<(), String> {
    let path = options_path()?;
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let line = format!("{KEY}{}", serde_json::to_string(packs).map_err(|e| e.to_string())?);
    let mut lines: Vec<String> = old.lines().map(String::from).collect();
    match lines.iter_mut().find(|l| l.starts_with(KEY)) {
        Some(l) => *l = line,
        None => lines.push(line),
    }
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&path, lines.join("\n") + "\n").map_err(|e| e.to_string())
}

/// The instance's resource packs, those on first (the top one first).
pub fn list() -> Result<Vec<Shader>, String> {
    let dir = shaders::pack_dir("resource")?;
    let on = packs_on();
    let from_modrinth = crate::modrinth::origins("resource");
    let mut out: Vec<(Option<usize>, Shader)> = shaders::pack_files(&dir)
        .into_iter()
        .map(|file| {
            let place = on.iter().position(|p| *p == format!("file/{file}"));
            let shader = Shader {
                id: file.clone(),
                name: shaders::title(&file),
                summary: shaders::description(&dir.join(&file)),
                enabled: place.is_some(),
                page: from_modrinth.get(&file).map(|slug| crate::modrinth::page("resource", slug)).unwrap_or_default(),
                modrinth: from_modrinth.get(&file).cloned(),
                file: Some(file),
                local: true,
                ..Default::default()
            };
            (place, shader)
        })
        .collect();
    // On first, the top one (last in the game's list) first; the rest by name.
    out.sort_by_key(|(place, _)| place.map_or((1, 0), |p| (0, usize::MAX - p)));
    Ok(out.into_iter().map(|(_, s)| s).collect())
}

/// Turns a pack on (on top of the others) or off.
pub fn set(file: &str, on: bool) -> Result<(), String> {
    let entry = format!("file/{file}");
    let mut packs: Vec<String> = packs_on().into_iter().filter(|p| *p != entry).collect();
    if on {
        packs.push(entry);
    }
    save_packs_on(&packs)
}

/// Turns it off and deletes the file.
pub fn remove(file: &str) -> Result<(), String> {
    set(file, false)?;
    shaders::remove_pack("resource", file)
}

pub fn add(name: &str, bytes: &[u8]) -> Result<(), String> {
    shaders::add_pack("resource", name, bytes).map(|_| ())
}

/// The instance's `resourcepacks/` folder, made if missing.
pub fn folder() -> Result<PathBuf, String> {
    shaders::pack_dir("resource")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `WCRAFT_HOME=<dir> cargo test -- --ignored resource_round_trip`
    #[test]
    #[ignore]
    fn resource_round_trip() {
        let zip = crate::shaders::tests::zip_with(&["pack.mcmeta"]);
        add("a.zip", &zip).unwrap();
        add("b.zip", &zip).unwrap();
        assert!(add("s.zip", &crate::shaders::tests::zip_with(&["shaders/x.fsh"])).is_err());
        set("a.zip", true).unwrap();
        set("b.zip", true).unwrap();
        let names = || list().unwrap().into_iter().map(|s| (s.id, s.enabled)).collect::<Vec<_>>();
        assert_eq!(names(), [("b.zip".to_string(), true), ("a.zip".to_string(), true)], "the top one first");
        assert_eq!(list().unwrap()[0].summary, "Test pack");
        set("b.zip", false).unwrap();
        assert_eq!(packs_on(), ["vanilla", "file/a.zip"]);
        remove("a.zip").unwrap();
        remove("b.zip").unwrap();
        assert!(list().unwrap().is_empty());
        assert_eq!(packs_on(), ["vanilla"]);
    }
}
