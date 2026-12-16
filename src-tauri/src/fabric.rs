//! The game on Fabric, installed and started the way Mojang's launcher does it: Mojang's Java runtime, the client,
//! its libraries and assets from Mojang's servers, Fabric Loader's libraries from Fabric's. Everything lies under
//! one folder (`root`); a file already there with the size its metadata gives is kept, so a second install only
//! fetches what is missing and works offline once complete.
use crate::task::{check_cancel, Emit, Slot};
use serde::Serialize;
use crate::update::Release;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const RUNTIMES: &str =
    "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";
const FABRIC_META: &str = "https://meta.fabricmc.net/v2/versions/loader";
const ASSETS: &str = "https://resources.download.minecraft.net";
const WORKERS: usize = 8;

/// What to install: the game's version and Fabric Loader's.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub minecraft: String,
    pub loader: String,
}

/// An installed game, ready to start: everything `command` needs, read from the files `install` keeps.
pub struct Installed {
    root: PathBuf,
    version: Value,
    fabric: Value,
    java: PathBuf,
    classpath: Vec<PathBuf>,
}

/// One file to have: where it comes from, where it goes and what it must be.
#[derive(Clone)]
struct Item {
    url: String,
    path: PathBuf,
    sha1: Option<String>,
    size: u64,
    executable: bool,
    /// Checked by its SHA-1 each time, not only by its size: the Java runtime, where one changed DLL of the right
    /// size keeps the game from starting ("Could not resolve JDK_Canonicalize").
    verify: bool,
}

impl Item {
    fn missing(&self) -> bool {
        match std::fs::metadata(&self.path) {
            Ok(m) if self.size > 0 && m.len() != self.size => true,
            Ok(_) => match (&self.sha1, self.verify) {
                (Some(sha1), true) => std::fs::read(&self.path).map_or(true, |b| sha1_hex(&b) != *sha1),
                _ => false,
            },
            Err(_) => true,
        }
    }
}

fn os_name() -> &'static str {
    if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "osx" } else { "linux" }
}

/// The key of Mojang's Java runtime list for this computer.
fn runtime_platform() -> Result<&'static str, String> {
    match (os_name(), std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("linux"),
        ("windows", "x86_64") => Ok("windows-x64"),
        ("windows", "aarch64") => Ok("windows-arm64"),
        (os, arch) => Err(format!("Нет Java для {os} {arch}")),
    }
}

/// Whether a library or argument's `rules` let it in here: none is yes; otherwise the last matching rule decides,
/// and nothing matching is no. Only the features in `features` are on.
fn allowed(rules: Option<&Value>, features: &[&str]) -> bool {
    let Some(rules) = rules.and_then(Value::as_array) else { return true };
    let mut allow = false;
    for rule in rules {
        let os = &rule["os"];
        let os_ok = os["name"].as_str().is_none_or(|n| n == os_name())
            && os["arch"].as_str().is_none_or(|a| a == "x86" && cfg!(target_pointer_width = "32"));
        let features_ok = rule["features"]
            .as_object()
            .is_none_or(|f| f.iter().all(|(k, v)| v.as_bool() == Some(features.contains(&k.as_str()))));
        if os_ok && features_ok {
            allow = rule["action"] == "allow";
        }
    }
    allow
}

/// A native library for another processor (`natives-windows-arm64`, `linux-aarch_64`): its rules only name the OS.
fn other_arch(name: &str) -> bool {
    let arm = name.ends_with("arm64") || name.ends_with("aarch_64");
    arm != (std::env::consts::ARCH == "aarch64")
}

/// `group:artifact:version[:classifier]` as a Maven path.
fn maven_path(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(':').collect();
    let (group, artifact, version) = (parts.first()?, parts.get(1)?, parts.get(2)?);
    let classifier = parts.get(3).map(|c| format!("-{c}")).unwrap_or_default();
    Some(format!("{}/{artifact}/{version}/{artifact}-{version}{classifier}.jar", group.replace('.', "/")))
}

/// `group:artifact[:classifier]`: libraries of the same key are one library in two versions.
fn library_key(name: &str) -> String {
    let parts: Vec<&str> = name.split(':').collect();
    let mut key = parts.iter().take(2).copied().collect::<Vec<_>>().join(":");
    if let Some(c) = parts.get(3) {
        key = format!("{key}:{c}");
    }
    key
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(20)).build()
}

fn sha1_hex(bytes: &[u8]) -> String {
    hex(&Sha1::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn get_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let response = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("{url}: ответ {code}"),
        ureq::Error::Transport(t) => format!("{url}: {t}"),
    })?;
    let mut body = Vec::new();
    response.into_reader().take(256 << 20).read_to_end(&mut body).map_err(|e| format!("{url}: {e}"))?;
    Ok(body)
}

/// A metadata file kept at `path`: read from there when it is there (and matches `sha1`), else fetched and kept.
fn metadata(agent: &ureq::Agent, url: &str, path: &Path, sha1: Option<&str>) -> Result<Value, String> {
    if let Ok(bytes) = std::fs::read(path) {
        if sha1.is_none_or(|s| sha1_hex(&bytes) == s) {
            if let Ok(v) = serde_json::from_slice(&bytes) {
                return Ok(v);
            }
        }
    }
    check_cancel()?;
    let bytes = get_bytes(agent, url)?;
    if sha1.is_some_and(|s| sha1_hex(&bytes) != s) {
        return Err(format!("{url}: файл повреждён"));
    }
    let value = serde_json::from_slice(&bytes).map_err(|e| format!("{url}: {e}"))?;
    write_file(path, &bytes)?;
    Ok(value)
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let partial = path.with_extension("partial");
    std::fs::write(&partial, bytes).map_err(|e| format!("{}: {e}", partial.display()))?;
    std::fs::rename(&partial, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Downloads one file to a temporary name, checks it and puts it in place.
fn fetch(agent: &ureq::Agent, item: &Item, done: &AtomicU64, stop: &AtomicBool) -> Result<(), String> {
    let response = agent.get(&item.url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("{}: ответ {code}", item.url),
        ureq::Error::Transport(t) => format!("{}: {t}", item.url),
    })?;
    if let Some(dir) = item.path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let partial = item.path.with_extension("partial");
    let mut file = std::fs::File::create(&partial).map_err(|e| format!("{}: {e}", partial.display()))?;
    let (mut reader, mut hash, mut buf, mut got) = (response.into_reader(), Sha1::new(), vec![0u8; 1 << 16], 0u64);
    loop {
        if stop.load(Relaxed) {
            return Err("Отменено".into());
        }
        let n = reader.read(&mut buf).map_err(|e| format!("{}: {e}", item.url))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", partial.display()))?;
        got += n as u64;
        done.fetch_add(n as u64, Relaxed);
    }
    drop(file);
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if (item.size > 0 && got != item.size) || item.sha1.as_ref().is_some_and(|s| *s != hex) {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("{}: файл скачался с ошибкой", item.url));
    }
    #[cfg(unix)]
    if item.executable {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::rename(&partial, &item.path).map_err(|e| format!("{}: {e}", item.path.display()))
}

/// Fetches the missing ones of `items` on several threads, reporting `progress` and stopping on a cancel or the
/// first error.
fn fetch_all(items: Vec<Item>, emit: &Emit) -> Result<(), String> {
    let missing: Vec<Item> = items.into_iter().filter(Item::missing).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let total: u64 = missing.iter().map(|i| i.size).sum();
    crate::applog::line(&format!("fabric: {} files to fetch, {} MB", missing.len(), total >> 20));
    let queue = Arc::new(Mutex::new(missing));
    let (done, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let error: Arc<Mutex<Option<String>>> = Arc::default();
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (queue, done, stop, error) = (queue.clone(), done.clone(), stop.clone(), error.clone());
            std::thread::spawn(move || {
                let agent = agent();
                while !stop.load(Relaxed) {
                    let Some(item) = queue.lock().unwrap().pop() else { break };
                    // One more try: Mojang's CDN drops a connection now and then.
                    let result = fetch(&agent, &item, &done, &stop).or_else(|_| fetch(&agent, &item, &done, &stop));
                    if let Err(e) = result {
                        error.lock().unwrap().get_or_insert(e);
                        stop.store(true, Relaxed);
                    }
                }
            })
        })
        .collect();
    while workers.iter().any(|w| !w.is_finished()) {
        if check_cancel().is_err() {
            stop.store(true, Relaxed);
        }
        emit("progress", json!({ "done": done.load(Relaxed).min(total), "total": total }));
        std::thread::sleep(Duration::from_millis(200));
    }
    emit("progress", Value::Null);
    check_cancel()?;
    let first = error.lock().unwrap().take();
    first.map_or(Ok(()), Err)
}

/// Where the game lives, inside the folder the player chose for heavy files.
pub fn root() -> PathBuf {
    crate::config::storage_dir().join("fabric")
}

/// Brings the game of `spec` to `root`: the steps go to `emit` as `step`, the downloads as `progress`.
pub fn install_in(root: &Path, spec: &Spec, emit: &Emit) -> Result<Installed, String> {
    let step = |text: &str| emit("step", Value::String(text.into()));
    let agent = agent();
    step("Проверяю файлы игры");
    let version_path = root.join("versions").join(&spec.minecraft).join(format!("{}.json", spec.minecraft));
    let version = match std::fs::read(&version_path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(v) => v,
        None => {
            let manifest = serde_json::from_slice::<Value>(&get_bytes(&agent, MANIFEST)?).map_err(|e| e.to_string())?;
            let entry = manifest["versions"]
                .as_array()
                .and_then(|a| a.iter().find(|v| v["id"] == spec.minecraft.as_str()))
                .ok_or_else(|| format!("Mojang не знает версию {}", spec.minecraft))?;
            let url = entry["url"].as_str().ok_or("Нет адреса версии")?;
            metadata(&agent, url, &version_path, entry["sha1"].as_str())?
        }
    };
    let fabric_id = format!("fabric-loader-{}-{}", spec.loader, spec.minecraft);
    let fabric = metadata(
        &agent,
        &format!("{FABRIC_META}/{}/{}/profile/json", spec.minecraft, spec.loader),
        &root.join("versions").join(&fabric_id).join(format!("{fabric_id}.json")),
        None,
    )?;

    let mut items = Vec::new();
    let file = |d: &Value, path: PathBuf| Item {
        url: d["url"].as_str().unwrap_or_default().into(),
        path,
        sha1: d["sha1"].as_str().map(String::from),
        size: d["size"].as_u64().unwrap_or(0),
        executable: false,
        verify: false,
    };
    let client = root.join("versions").join(&spec.minecraft).join(format!("{}.jar", spec.minecraft));
    items.push(file(&version["downloads"]["client"], client.clone()));

    // The classpath: Fabric's libraries, then the game's not replaced by one of them, then the game.
    let libraries = root.join("libraries");
    let mut classpath = Vec::new();
    let mut keys = std::collections::HashSet::new();
    for lib in fabric["libraries"].as_array().into_iter().flatten() {
        let name = lib["name"].as_str().unwrap_or_default();
        let path = maven_path(name).ok_or_else(|| format!("Библиотека Fabric {name}?"))?;
        let base = lib["url"].as_str().unwrap_or("https://maven.fabricmc.net/").trim_end_matches('/');
        let item = Item {
            url: format!("{base}/{path}"),
            path: libraries.join(&path),
            sha1: lib["sha1"].as_str().map(String::from),
            size: lib["size"].as_u64().unwrap_or(0),
            executable: false,
            verify: false,
        };
        keys.insert(library_key(name));
        classpath.push(item.path.clone());
        items.push(item);
    }
    for lib in version["libraries"].as_array().into_iter().flatten() {
        let name = lib["name"].as_str().unwrap_or_default();
        let artifact = &lib["downloads"]["artifact"];
        if !allowed(lib.get("rules"), &[]) || other_arch(name) || artifact.is_null() || keys.contains(&library_key(name)) {
            continue;
        }
        let path = libraries.join(artifact["path"].as_str().ok_or_else(|| format!("Библиотека {name}?"))?);
        classpath.push(path.clone());
        items.push(file(artifact, path));
    }
    classpath.push(client);

    // Not the version's `logging` config: it prints XML events for Mojang's launcher; the game's own prints
    // the plain lines the window's log shows, and writes logs/latest.log the same.

    let index_ref = &version["assetIndex"];
    let index_id = index_ref["id"].as_str().ok_or("Нет индекса ресурсов")?;
    let index = metadata(
        &agent,
        index_ref["url"].as_str().unwrap_or_default(),
        &root.join("assets/indexes").join(format!("{index_id}.json")),
        index_ref["sha1"].as_str(),
    )?;
    for object in index["objects"].as_object().into_iter().flatten().map(|(_, o)| o) {
        let hash = object["hash"].as_str().unwrap_or_default();
        if hash.len() < 2 {
            continue;
        }
        items.push(Item {
            url: format!("{ASSETS}/{}/{hash}", &hash[..2]),
            path: root.join("assets/objects").join(&hash[..2]).join(hash),
            sha1: Some(hash.into()),
            size: object["size"].as_u64().unwrap_or(0),
            executable: false,
            verify: false,
        });
    }

    let component = version["javaVersion"]["component"].as_str().ok_or("Не указана Java")?;
    let runtime = root.join("runtime").join(component);
    let platform = runtime_platform()?;
    let manifest_path = root.join("runtime").join(format!("{component}.json"));
    let manifest = match std::fs::read(&manifest_path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(m) => m,
        None => {
            let all = serde_json::from_slice::<Value>(&get_bytes(&agent, RUNTIMES)?).map_err(|e| e.to_string())?;
            let entry = &all[platform][component][0]["manifest"];
            let url = entry["url"].as_str().ok_or_else(|| format!("Mojang не даёт {component} для {platform}"))?;
            metadata(&agent, url, &manifest_path, entry["sha1"].as_str())?
        }
    };
    for (path, entry) in manifest["files"].as_object().into_iter().flatten() {
        let target = runtime.join(path);
        match entry["type"].as_str() {
            Some("file") => items.push(Item {
                executable: entry["executable"].as_bool().unwrap_or(false),
                verify: true,
                ..file(&entry["downloads"]["raw"], target)
            }),
            Some("directory") => std::fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?,
            // Only license texts are links; Windows has no use for them.
            #[cfg(unix)]
            Some("link") => {
                if let (Some(to), false) = (entry["target"].as_str(), target.symlink_metadata().is_ok()) {
                    if let Some(dir) = target.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::os::unix::fs::symlink(to, &target);
                }
            }
            _ => {}
        }
    }
    let java = runtime.join(if cfg!(windows) { "bin/javaw.exe" } else { "bin/java" });

    step("Скачиваю игру");
    fetch_all(items, emit)?;
    Ok(Installed { root: root.to_path_buf(), version, fabric, java, classpath })
}

/// Who plays, where, and how the game is started.
pub struct Launch<'a> {
    pub name: &'a str,
    pub uuid: &'a str,
    pub token: &'a str,
    /// `host:port` to join at once.
    pub server: Option<&'a str>,
    pub game_dir: &'a Path,
    /// `-javaagent:` values, e.g. authlib-injector's `<jar>=<API root>`.
    pub agents: Vec<String>,
    pub jvm_args: Vec<String>,
    pub game_args: Vec<String>,
}

/// The arguments of one list (`arguments.game` or `.jvm`): plain strings and those whose rules let them in.
fn arguments(list: &Value, features: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for arg in list.as_array().into_iter().flatten() {
        match arg {
            Value::String(s) => out.push(s.clone()),
            Value::Object(_) if allowed(arg.get("rules"), features) => match &arg["value"] {
                Value::String(s) => out.push(s.clone()),
                Value::Array(a) => out.extend(a.iter().filter_map(|v| v.as_str().map(String::from))),
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn substitute(arg: &str, vars: &[(&str, String)]) -> String {
    let mut out = arg.to_owned();
    for (key, value) in vars {
        out = out.replace(&format!("${{{key}}}"), value);
    }
    out
}

impl Installed {
    /// The command that starts the game, in its own folder.
    pub fn command(&self, launch: &Launch) -> Result<Command, String> {
        std::fs::create_dir_all(launch.game_dir).map_err(|e| format!("{}: {e}", launch.game_dir.display()))?;
        let natives = self.root.join("natives").join(self.version["id"].as_str().unwrap_or("game"));
        let separator = if cfg!(windows) { ";" } else { ":" };
        let classpath = self.classpath.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(separator);
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let vars = [
            ("natives_directory", path(&natives)),
            ("launcher_name", "kolhoz-launcher".into()),
            ("launcher_version", env!("CARGO_PKG_VERSION").into()),
            ("classpath", classpath),
            ("classpath_separator", separator.into()),
            ("library_directory", path(&self.root.join("libraries"))),
            ("version_name", self.fabric["id"].as_str().unwrap_or_default().into()),
            ("auth_player_name", launch.name.into()),
            ("game_directory", path(launch.game_dir)),
            ("assets_root", path(&self.root.join("assets"))),
            ("assets_index_name", self.version["assetIndex"]["id"].as_str().unwrap_or_default().into()),
            ("auth_uuid", launch.uuid.replace('-', "")),
            ("auth_access_token", launch.token.into()),
            ("clientid", String::new()),
            ("auth_xuid", String::new()),
            ("user_type", "msa".into()),
            ("version_type", self.version["type"].as_str().unwrap_or("release").into()),
            ("quickPlayMultiplayer", launch.server.unwrap_or_default().into()),
        ];
        let features: &[&str] = if launch.server.is_some() { &["is_quick_play_multiplayer"] } else { &[] };

        let mut args: Vec<String> = launch.agents.iter().map(|a| format!("-javaagent:{a}")).collect();
        args.extend(launch.jvm_args.iter().cloned());
        args.extend(arguments(&self.fabric["arguments"]["jvm"], features));
        args.extend(arguments(&self.version["arguments"]["jvm"], features));
        args.push(self.fabric["mainClass"].as_str().ok_or("Нет главного класса Fabric")?.into());
        args.extend(arguments(&self.version["arguments"]["game"], features));
        args.extend(arguments(&self.fabric["arguments"]["game"], features));
        args.extend(launch.game_args.iter().cloned());

        let mut command = Command::new(&self.java);
        command.args(args.iter().map(|a| substitute(a, &vars))).current_dir(launch.game_dir).stdin(std::process::Stdio::null());
        Ok(command)
    }
}

/// A file of the pack (authlib-injector, a mod) in `root/files`, downloaded from the releases folder when missing.
fn pack_file(root: &Path, release: &Release, emit: &Emit) -> Result<PathBuf, String> {
    if !crate::shaders::plain(&release.name) {
        return Err(format!("Плохое имя файла в паке: {}", release.name));
    }
    let path = root.join("files").join(&release.name);
    // By its SHA-256, not only its size: a damaged or changed file of the same size is fetched again.
    let kept = std::fs::metadata(&path).is_ok_and(|m| m.len() == release.size)
        && std::fs::read(&path).is_ok_and(|b| hex(&sha2::Sha256::digest(&b)) == release.sha256);
    if kept {
        return Ok(path);
    }
    std::fs::create_dir_all(root.join("files")).map_err(|e| e.to_string())?;
    let partial = path.with_extension("part");
    let progress = |done, total| emit("progress", json!({ "done": done, "total": total }));
    crate::update::download_client(release, &partial, &progress)?;
    emit("progress", Value::Null);
    std::fs::rename(&partial, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// The list of the mods this launcher put in a `mods` folder, so the next pack's take their place and the
/// player's own stay.
pub(crate) const PLACED: &str = ".kolhoz-pack";

/// Puts the pack's mods in `mods`, taking away those an earlier pack put there and this one has not.
fn place_mods(mods_dir: &Path, files: &[PathBuf]) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", mods_dir.display());
    std::fs::create_dir_all(mods_dir).map_err(err)?;
    let names: Vec<String> = files.iter().filter_map(|f| f.file_name()?.to_str().map(String::from)).collect();
    let list = mods_dir.join(PLACED);
    for old in std::fs::read_to_string(&list).unwrap_or_default().lines() {
        if !old.is_empty() && !old.contains(['/', '\\']) && !names.iter().any(|n| n == old) {
            let _ = std::fs::remove_file(mods_dir.join(old));
        }
    }
    for (file, name) in files.iter().zip(&names) {
        let target = mods_dir.join(name);
        // By content: a new build of a mod may keep its name and size.
        if std::fs::read(&target).ok() != std::fs::read(file).ok() {
            std::fs::copy(file, &target).map_err(err)?;
        }
    }
    std::fs::write(&list, names.join("\n")).map_err(err)
}

/// The folder the game plays in. The launcher was WCraft up to 0.6.5: the folder and the marks in its `mods` from
/// then take their new names here.
pub(crate) fn instance_dir(root: &Path, name: &str) -> PathBuf {
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let all = root.join("instances");
    let dir = crate::config::renamed(all.join("WCraft"), all.join(name));
    for (old, new) in [(".wcraft-pack", PLACED), (".wcraft-game", crate::mods::GAME)] {
        let old = dir.join("mods").join(old);
        if old.is_file() {
            let _ = std::fs::rename(&old, old.with_file_name(new));
        }
    }
    dir
}

/// The map mod was `wcraft_map` before the rename: once the pack has `kolhoz_map`, the player's map, waypoints,
/// settings and key bindings from then go under its names. What cannot be moved now is tried at the next start.
fn adopt_map_files(game_dir: &Path) {
    let has_map = std::fs::read_to_string(game_dir.join("mods").join(PLACED)).unwrap_or_default().contains("kolhoz_map");
    if !has_map {
        return;
    }
    let moved = |old: &str, new: &str| crate::config::renamed(game_dir.join(old), game_dir.join(new));
    moved("wcraft_map", "kolhoz_map");
    for (old, new) in [
        ("kolhoz_map/waypoints/wcraft-hub.txt", "kolhoz_map/waypoints/kolhoz-hub.txt"),
        ("kolhoz_map/waypoints/wcraft-arena.txt", "kolhoz_map/waypoints/kolhoz-arena.txt"),
        ("config/wcraft_map.properties", "config/kolhoz_map.properties"),
        ("config/wcraft_map.voicekeys", "config/kolhoz_map.voicekeys"),
    ] {
        moved(old, new);
    }
    let options = game_dir.join("options.txt");
    let Ok(text) = std::fs::read_to_string(&options) else { return };
    if text.contains("key.wcraft_map.") {
        let new = game_dir.join("options.txt.new");
        let _ = std::fs::write(&new, text.replace("key.wcraft_map.", "key.kolhoz_map.")).and_then(|()| std::fs::rename(&new, &options));
    }
}

/// The pack's game, installed with its files, ready for `play`.
pub struct Ready {
    installed: Installed,
    injector: Option<PathBuf>,
    game_dir: PathBuf,
}

fn spec(fabric: &crate::config::Fabric) -> Spec {
    Spec { minecraft: fabric.minecraft.clone(), loader: fabric.loader.clone() }
}

/// Installs the pack's game and puts its files in place: authlib-injector, the mods in the game's `mods` folder.
pub fn setup(emit: &Emit) -> Result<Ready, String> {
    let pack = crate::config::pack();
    let fabric = pack.fabric.ok_or("Пак не называет версию игры")?;
    let root = root();
    let installed = install_in(&root, &spec(&fabric), emit)?;
    emit("step", Value::String("Скачиваю моды".into()));
    let injector = fabric.injector.as_ref().map(|r| pack_file(&root, r, emit)).transpose()?;
    let mods = fabric.mods.iter().map(|r| pack_file(&root, r, emit)).collect::<Result<Vec<_>, _>>()?;
    let game_dir = instance_dir(&root, &pack.instance);
    place_mods(&game_dir.join("mods"), &mods)?;
    adopt_map_files(&game_dir);
    for off in crate::mods::follow_game(&game_dir.join("mods"), &fabric.minecraft) {
        emit("log", Value::String(format!("Мод {off} не вышел под Minecraft {}, выключен", fabric.minecraft)));
    }
    check_cancel()?;
    Ok(Ready { installed, injector, game_dir })
}

/// Signs `name` in to the server and starts the game joining it; returns when the game ends. The game's output
/// goes to the window as `log`, and it runs in `slot`, so a cancel ends it.
pub fn play(ready: Ready, name: &str, slot: &Slot, emit: &Emit) -> Result<(), String> {
    let settings = crate::config::Settings::load();
    let step = |text: &str| emit("step", Value::String(text.into()));
    step("Вхожу на сервер");
    let session = crate::auth::join(name)?.ok_or("Сервис входа не дал сессию игры")?;
    let field = |key: &str| session[key].as_str().map(String::from).ok_or(format!("В сессии нет {key}"));
    let (name, uuid, token) = (field("name")?, field("uuid")?, field("token")?);
    // The skin others see comes with the profile from the service: give it the one picked here.
    if let Err(e) = crate::skins::publish(&name) {
        emit("log", Value::String(format!("Скин не опубликован: {e}")));
    }

    // authlib-injector sends the game's sign-in and skins to our service in place of Mojang's.
    let agents = ready.injector.map(|jar| format!("{}={}", jar.to_string_lossy(), crate::auth::url("/yggdrasil"))).into_iter().collect();
    // The setting's words are the JVM's options; the heap defaults to 4 GB.
    let mut jvm_args: Vec<String> = settings.game_args.split_whitespace().map(String::from).collect();
    if !jvm_args.iter().any(|a| a.starts_with("-Xmx")) {
        jvm_args.push("-Xmx4G".into());
    }
    let server = if settings.picks_route() {
        match crate::ping::auto(&crate::config::pack()) {
            Ok((address, status)) => {
                let ping = status.ping_ms.map(|ms| format!(", {ms} мс")).unwrap_or_default();
                emit("log", Value::String(format!("Маршрут: {address}{ping}")));
                address
            }
            Err(e) => {
                let fallback = settings.server();
                emit("log", Value::String(format!("Не удалось выбрать маршрут ({e}), подключаюсь к {fallback}")));
                fallback
            }
        }
    } else {
        settings.server()
    };
    let launch = Launch {
        name: &name,
        uuid: &uuid,
        token: &token,
        server: Some(&server),
        game_dir: &ready.game_dir,
        agents,
        jvm_args,
        game_args: Vec::new(),
    };
    let installed = &ready.installed;
    let command = installed.command(&launch)?;
    step("Игра запущена");
    emit("log", Value::String(format!("> {} {}", installed.java.display(), installed.fabric["id"].as_str().unwrap_or_default())));
    crate::task::run_command(command, slot, emit).map(drop)
}

/// The game of `spec` was installed here once (`install` fetches what went missing since).
fn is_installed(spec: &Spec) -> bool {
    let id = format!("fabric-loader-{}-{}", spec.loader, spec.minecraft);
    let root = root();
    root.join("versions").join(&id).join(format!("{id}.json")).is_file()
        && root.join("versions").join(&spec.minecraft).join(format!("{}.jar", spec.minecraft)).is_file()
}

/// The name picked to play, kept in the launcher's folder.
fn picked_file() -> PathBuf {
    crate::config::data_dir().join("account")
}

pub fn select(name: &str) -> Result<(), String> {
    std::fs::write(picked_file(), name).map_err(|e| e.to_string())
}

pub fn offline_uuid(name: &str) -> String {
    let mut hash = md5::compute(format!("OfflinePlayer:{name}").as_bytes()).0;
    hash[6] = (hash[6] & 0x0f) | 0x30;
    hash[8] = (hash[8] & 0x3f) | 0x80;
    let h: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

#[derive(Clone, Serialize, serde::Deserialize)]
pub struct Account {
    pub name: String,
    pub uuid: String,
    pub offline: bool,
}

#[derive(Serialize)]
pub struct Status {
    /// Always None: a leftover of the Horizon CLI the window still reads.
    pub cli: Option<String>,
    pub account: Option<Account>,
    pub accounts: Vec<Account>,
    pub owner: bool,
    pub installed: bool,
    pub prepared: bool,
    pub instance: bool,
    pub pack: crate::config::Pack,
    pub server: String,
}

/// What the window shows: the accounts are those logged in here, the picked one first in line to play.
pub fn status() -> Status {
    let pack = crate::config::pack();
    let server = crate::config::Settings::load().server();
    let accounts: Vec<Account> = crate::auth::logged_in()
        .into_iter()
        .map(|name| Account { uuid: offline_uuid(&name), name, offline: false })
        .collect();
    let picked = std::fs::read_to_string(picked_file()).unwrap_or_default();
    let account = accounts.iter().find(|a| a.name == picked.trim()).or(accounts.first()).cloned();
    let installed = pack.fabric.as_ref().is_some_and(|f| is_installed(&spec(f)));
    Status { cli: None, account, accounts, owner: true, installed, prepared: installed, instance: true, pack, server }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let only = |os: &str| json!([{ "action": "allow", "os": { "name": os } }]);
        assert!(allowed(None, &[]));
        assert!(allowed(Some(&only(os_name())), &[]));
        assert!(!allowed(Some(&only("osx-or-nothing")), &[]));
        let quick = json!([{ "action": "allow", "features": { "is_quick_play_multiplayer": true } }]);
        assert!(allowed(Some(&quick), &["is_quick_play_multiplayer"]));
        assert!(!allowed(Some(&quick), &[]));
        let not_here = json!([{ "action": "allow" }, { "action": "disallow", "os": { "name": os_name() } }]);
        assert!(!allowed(Some(&not_here), &[]));
    }

    #[test]
    fn maven() {
        assert_eq!(maven_path("org.ow2.asm:asm:9.10.1").unwrap(), "org/ow2/asm/asm/9.10.1/asm-9.10.1.jar");
        assert_eq!(
            maven_path("org.lwjgl:lwjgl:3.4.3:natives-linux").unwrap(),
            "org/lwjgl/lwjgl/3.4.3/lwjgl-3.4.3-natives-linux.jar"
        );
        assert_eq!(library_key("org.lwjgl:lwjgl:3.4.3:natives-linux"), "org.lwjgl:lwjgl:natives-linux");
        assert_eq!(library_key("org.ow2.asm:asm:9.10.1"), "org.ow2.asm:asm");
        assert!(other_arch("org.lwjgl:lwjgl:3.4.3:natives-windows-arm64") != (std::env::consts::ARCH == "aarch64"));
    }

    #[test]
    fn argument_lists() {
        let list = json!([
            "--username", "${auth_player_name}",
            { "rules": [{ "action": "allow", "features": { "is_demo_user": true } }], "value": "--demo" },
            { "rules": [{ "action": "allow", "features": { "is_quick_play_multiplayer": true } }],
              "value": ["--quickPlayMultiplayer", "${quickPlayMultiplayer}"] }
        ]);
        assert_eq!(arguments(&list, &[]), ["--username", "${auth_player_name}"]);
        assert_eq!(
            arguments(&list, &["is_quick_play_multiplayer"]),
            ["--username", "${auth_player_name}", "--quickPlayMultiplayer", "${quickPlayMultiplayer}"]
        );
        assert_eq!(substitute("-cp=${classpath}", &[("classpath", "a:b".into())]), "-cp=a:b");
    }

    #[test]
    fn mods_follow_the_pack() {
        let dir = std::env::temp_dir().join(format!("kolhoz-place-mods-{}", std::process::id()));
        let (files, mods) = (dir.join("files"), dir.join("mods"));
        std::fs::create_dir_all(&files).unwrap();
        std::fs::create_dir_all(&mods).unwrap();
        for (name, text) in [("a.jar", "a"), ("b.jar", "b"), ("c.jar", "cc")] {
            std::fs::write(files.join(name), text).unwrap();
        }
        std::fs::write(mods.join("own.jar"), "mine").unwrap();
        place_mods(&mods, &[files.join("a.jar"), files.join("b.jar")]).unwrap();
        std::fs::write(files.join("b.jar"), "b2").unwrap();
        place_mods(&mods, &[files.join("b.jar"), files.join("c.jar")]).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(&mods).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, [PLACED, "b.jar", "c.jar", "own.jar"]);
        assert_eq!(std::fs::read_to_string(mods.join("b.jar")).unwrap(), "b2");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_instance_keeps_its_files() {
        let root = std::env::temp_dir().join(format!("kolhoz-instance-{}", std::process::id()));
        let old = root.join("instances/WCraft");
        std::fs::create_dir_all(old.join("mods")).unwrap();
        std::fs::write(old.join("options.txt"), "fov:1").unwrap();
        std::fs::write(old.join("mods/.wcraft-pack"), "a.jar").unwrap();
        std::fs::write(old.join("mods/.wcraft-game"), "26.4").unwrap();
        let dir = instance_dir(&root, "KOLHOZ");
        assert_eq!(dir, root.join("instances/KOLHOZ"));
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(dir.join("options.txt")).unwrap(), "fov:1");
        assert_eq!(std::fs::read_to_string(dir.join("mods").join(PLACED)).unwrap(), "a.jar");
        assert_eq!(std::fs::read_to_string(dir.join("mods").join(crate::mods::GAME)).unwrap(), "26.4");
        // A second start, and a folder left over beside the new one, change nothing.
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(instance_dir(&root, "KOLHOZ"), dir);
        assert!(old.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn old_map_files_follow_the_renamed_mod() {
        let game = std::env::temp_dir().join(format!("kolhoz-map-{}", std::process::id()));
        for dir in ["mods", "config", "wcraft_map/waypoints"] {
            std::fs::create_dir_all(game.join(dir)).unwrap();
        }
        let write = |file: &str, text: &str| std::fs::write(game.join(file), text).unwrap();
        let read = |file: &str| std::fs::read_to_string(game.join(file)).unwrap();
        write("wcraft_map/waypoints/wcraft-hub.txt", "home");
        write("config/wcraft_map.properties", "zoom=2");
        write("options.txt", "fov:1\nkey_key.wcraft_map.map:key.keyboard.j\n");
        write("mods/.kolhoz-pack", "fabric-0-wcraft_map-0.3.1.jar");
        adopt_map_files(&game);
        assert!(game.join("wcraft_map").exists(), "the old mod still reads them");
        write("mods/.kolhoz-pack", "fabric-0-kolhoz_map-0.3.1.jar");
        for _ in 0..2 {
            adopt_map_files(&game);
            assert!(!game.join("wcraft_map").exists());
            assert_eq!(read("kolhoz_map/waypoints/kolhoz-hub.txt"), "home");
            assert_eq!(read("config/kolhoz_map.properties"), "zoom=2");
            assert_eq!(read("options.txt"), "fov:1\nkey_key.kolhoz_map.map:key.keyboard.j\n");
        }
        std::fs::remove_dir_all(&game).unwrap();
    }

    /// `play` as the Play button runs it: the published pack (`pack.json` in `KOLHOZ_HOME`, from release-pack.sh
    /// --fabric…), its files from the accounts service at `KOLHOZ_AUTH_URL`, a session for `KOLHOZ_FABRIC_NAME`
    /// (logged in: `auth.json`), the game joining the pack's server; returns when the game is closed:
    /// `KOLHOZ_HOME=<dir> KOLHOZ_AUTH_URL=http://127.0.0.1:<port> KOLHOZ_FABRIC_NAME=<name> cargo test -- --ignored --nocapture plays_the_pack`
    #[test]
    #[ignore]
    fn plays_the_pack() {
        let name = std::env::var("KOLHOZ_FABRIC_NAME").expect("KOLHOZ_FABRIC_NAME");
        let emit: Emit = Arc::new(|kind, value| {
            if kind != "progress" {
                println!("{kind}: {value}");
            }
        });
        // With KOLHOZ_FABRIC_CANCEL=<seconds>, the Cancel button that long after the start: the game must end.
        static SLOT: Slot = Mutex::new(None);
        if let Ok(after) = std::env::var("KOLHOZ_FABRIC_CANCEL") {
            let after = Duration::from_secs(after.parse().unwrap());
            std::thread::spawn(move || {
                std::thread::sleep(after);
                crate::task::cancel(&SLOT);
            });
            assert_eq!(play(setup(&emit).unwrap(), &name, &SLOT, &emit), Err("Отменено".into()));
            return;
        }
        play(setup(&emit).unwrap(), &name, &SLOT, &emit).unwrap();
    }

    /// Installs 26.4 with Fabric Loader 0.20.1 into `KOLHOZ_FABRIC_ROOT` (about 1 GB, kept between runs) and,
    /// with `KOLHOZ_FABRIC_SERVER=host:port`, starts it joining there as `KOLHOZ_FABRIC_NAME` (default Tester):
    /// `KOLHOZ_FABRIC_ROOT=<dir> cargo test -- --ignored --nocapture installs_and_starts`
    #[test]
    #[ignore]
    fn installs_and_starts() {
        let root = PathBuf::from(std::env::var("KOLHOZ_FABRIC_ROOT").expect("KOLHOZ_FABRIC_ROOT"));
        let emit: Emit = Arc::new(|kind, value| {
            if kind != "progress" {
                println!("{kind}: {value}");
            }
        });
        let spec = Spec { minecraft: "26.4".into(), loader: "0.20.1".into() };
        let started = std::time::Instant::now();
        let installed = install_in(&root, &spec, &emit).unwrap();
        println!("installed in {:?}", started.elapsed());
        let again = std::time::Instant::now();
        install_in(&root, &spec, &emit).unwrap();
        println!("checked again in {:?}", again.elapsed());
        let Ok(server) = std::env::var("KOLHOZ_FABRIC_SERVER") else { return };
        let name = std::env::var("KOLHOZ_FABRIC_NAME").unwrap_or("Tester".into());
        let uuid = offline_uuid(&name);
        let game_dir = root.join("instances/test");
        let launch = Launch {
            name: &name,
            uuid: &uuid,
            token: "0",
            server: Some(&server),
            game_dir: &game_dir,
            agents: std::env::var("KOLHOZ_FABRIC_AGENT").ok().into_iter().collect(),
            jvm_args: vec!["-Xmx2G".into()],
            game_args: Vec::new(),
        };
        let mut command = installed.command(&launch).unwrap();
        println!("{command:?}");
        let status = command.status().unwrap();
        println!("game exited: {status}");
    }
}
