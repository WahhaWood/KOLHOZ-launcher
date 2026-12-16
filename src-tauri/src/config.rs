use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::LazyLock};

/// What the launcher plays: baked in (`kolhoz.json`), the game version and server overridden by the pack the
/// service published last.
#[derive(Deserialize, Serialize, Clone)]
pub struct Pack {
    pub server: String,
    pub direct_server: String,
    pub proxy_server: String,
    pub horizon_version: String,
    pub instance: String,
    /// The accounts service (backend/auth): registration, login, join. Its address when `endpoint` can't say.
    pub auth: String,
    /// Where the accounts service's current address is published (scripts/publish-endpoint.sh): its tunnel
    /// gets a new one on every start.
    #[serde(default)]
    pub endpoint: String,
    /// Other addresses of the same service, tried when `auth` and `endpoint` don't answer (a provider that blocks
    /// one name).
    #[serde(default)]
    pub mirrors: Vec<String>,
    /// The game program with the pack's mods compiled in, for this platform (`Published::client`).
    #[serde(default)]
    pub client: Option<crate::update::Release>,
    /// The server runs in online mode with our session service (`Published::sessions`).
    #[serde(default)]
    pub sessions: bool,
    /// Horizon's own build of `horizon_version` for this platform, mirrored on our service (`Published::base`).
    #[serde(default)]
    pub base: Option<crate::update::Release>,
    /// The sources of the pack's client mods (`Published::mods_source`).
    #[serde(default)]
    pub mods_source: Option<crate::update::Release>,
    /// The game on Fabric (`Published::fabric`); without a published one, `kolhoz.json`'s versions and no files.
    #[serde(default)]
    pub fabric: Option<Fabric>,
}

/// The game on Fabric: Minecraft's and Fabric Loader's versions, and files from the releases folder.
#[derive(Deserialize, Serialize, Clone)]
pub struct Fabric {
    pub minecraft: String,
    pub loader: String,
    /// authlib-injector, pointing the game at our accounts service's Yggdrasil API.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub injector: Option<crate::update::Release>,
    /// Client mods, put in the game's `mods` folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mods: Vec<crate::update::Release>,
}

pub fn pack() -> Pack {
    let mut pack: Pack = serde_json::from_str(include_str!("../kolhoz.json")).expect("kolhoz.json");
    if let Some(published) = published() {
        pack.horizon_version = published.horizon_version;
        pack.server = published.server;
        pack.client = published.client.get(crate::update::PLATFORM).cloned();
        pack.sessions = published.sessions;
        pack.base = published.base.filter(|b| b.version == pack.horizon_version).and_then(|b| b.files.get(crate::update::PLATFORM).cloned());
        pack.mods_source = published.mods_source;
        if published.fabric.is_some() {
            pack.fabric = published.fabric;
        }
    }
    pack
}

/// The pack the service publishes at `/launcher/pack.json` (`scripts/release-pack.sh`), kept here once its
/// signature checked (`update::refresh_pack`). `serial` only grows: an older pack, even signed, is not taken.
#[derive(Deserialize, Serialize)]
pub struct Published {
    pub serial: u64,
    pub horizon_version: String,
    pub server: String,
    /// Per platform (`update::PLATFORM`): the game program we build with the pack's mods, a zip in the releases
    /// folder (`scripts/release-pack.sh --client`). None: the version as Horizon published it.
    #[serde(default)]
    pub client: BTreeMap<String, crate::update::Release>,
    /// Horizon's release archives of `horizon_version` as GitHub serves them, kept on our service for players GitHub does
    /// not reach (`release-pack.sh --base`). Taken only while `version` is the pack's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<PublishedBase>,
    /// The server runs in online mode: the game gets a session from our service (`release-pack.sh --sessions`).
    #[serde(default)]
    pub sessions: bool,
    /// A zip of the client mods' sources (`mods/client`, `release-pack.sh --mods-source`): the experimental mods page
    /// compiles them with the player's own mods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mods_source: Option<crate::update::Release>,
    /// The game on Fabric (`release-pack.sh --fabric`, `--fabric-injector`, `--fabric-mods`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fabric: Option<Fabric>,
}

#[derive(Deserialize, Serialize)]
pub struct PublishedBase {
    pub version: String,
    /// Per platform (`update::PLATFORM`).
    pub files: BTreeMap<String, crate::update::Release>,
}

pub fn published() -> Option<Published> {
    fs::read(data_dir().join("pack.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

pub fn save_published(pack: &Published) -> Result<(), String> {
    let (file, new) = (data_dir().join("pack.json"), data_dir().join("pack.json.new"));
    let json = serde_json::to_vec_pretty(pack).map_err(|e| e.to_string())?;
    fs::write(&new, json).and_then(|()| fs::rename(&new, &file)).map_err(|e| e.to_string())
}

pub fn data_dir() -> PathBuf {
    let dir = std::env::var_os("KOLHOZ_HOME").map(PathBuf::from).unwrap_or_else(|| DEFAULT_DATA.clone());
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Settled once per run, so every thread sees the same folder whether or not the old one could be renamed.
static DEFAULT_DATA: LazyLock<PathBuf> = LazyLock::new(|| {
    let base = dirs::data_dir().unwrap_or_else(std::env::temp_dir);
    match option_env!("KOLHOZ_DATA_NAME") {
        Some(name) => base.join(name),
        None if cfg!(test) => std::env::temp_dir().join("kolhoz-launcher-tests"), // never the player's own data
        None => renamed(base.join("wcraft-launcher"), base.join("kolhoz-launcher")),
    }
});

/// The launcher was WCraft up to 0.6.5: its `old` folder or file becomes `new`. While something holds it (Windows), `old`
/// stays in use until a later start.
pub fn renamed(old: PathBuf, new: PathBuf) -> PathBuf {
    if !new.exists() && old.exists() && fs::rename(&old, &new).is_err() {
        return old;
    }
    new
}

/// The webview's folders from when the app's id was `dev.wcraft.launcher`: only its caches.
pub fn drop_old_webview_data() {
    for base in [dirs::data_dir(), dirs::data_local_dir(), dirs::cache_dir(), dirs::config_dir()].into_iter().flatten() {
        let _ = fs::remove_dir_all(base.join("dev.wcraft.launcher"));
    }
}

/// Where the heavy part (the CLI's `horizon` and the game's `game` folders) lives: the player's choice or `data_dir()`.
pub fn storage_dir() -> PathBuf {
    let custom = Settings::load().storage;
    if custom.trim().is_empty() {
        return data_dir();
    }
    let dir = PathBuf::from(custom);
    let _ = fs::create_dir_all(&dir);
    dir
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Empty: use the selected route.
    pub server: String,
    pub connection_route: ConnectionRoute,
    /// stay | minimize | hide
    pub while_playing: String,
    pub game_args: String,
    pub accent: String,
    /// Empty: the game and the CLI's data live in the launcher's folder. Otherwise the folder they were moved to
    /// (`set_storage` in `lib.rs`); accounts, skins and settings stay in the launcher's own folder.
    pub storage: String,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionRoute {
    /// The fastest reachable route: the launcher pings both and picks one; `pack.server` is the fallback.
    /// Serialized as `pack` for settings saved by older versions.
    #[default]
    #[serde(rename = "pack", alias = "auto")]
    Auto,
    Direct,
    Proxy,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: String::new(),
            connection_route: ConnectionRoute::Auto,
            while_playing: "minimize".into(),
            game_args: String::new(),
            accent: "violet".into(),
            storage: String::new(),
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        fs::read(data_dir().join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        fs::write(data_dir().join("settings.json"), json).map_err(|e| e.to_string())
    }

    pub fn server(&self) -> String {
        let s = self.server.trim();
        if !s.is_empty() {
            return s.to_owned();
        }
        let pack = pack();
        match self.connection_route {
            ConnectionRoute::Auto => pack.server,
            ConnectionRoute::Direct => pack.direct_server,
            ConnectionRoute::Proxy => pack.proxy_server,
        }
    }

    /// Whether the address is chosen by pinging both routes rather than set by the player.
    pub fn picks_route(&self) -> bool {
        self.server.trim().is_empty() && matches!(self.connection_route, ConnectionRoute::Auto)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_route_preserves_existing_settings() {
        let legacy: Settings = serde_json::from_str(r#"{"server":"  localhost:25565  "}"#).unwrap();
        assert!(matches!(legacy.connection_route, ConnectionRoute::Auto));
        assert_eq!(legacy.server(), "localhost:25565");
        assert!(!legacy.picks_route());

        let auto: Settings = serde_json::from_str(r#"{"connection_route":"pack"}"#).unwrap();
        assert!(auto.picks_route());
        assert_eq!(auto.server(), "193.84.3.56:25565");
        assert!(serde_json::to_string(&auto).unwrap().contains(r#""connection_route":"pack""#));

        let direct: Settings = serde_json::from_str(r#"{"connection_route":"direct"}"#).unwrap();
        assert_eq!(direct.server(), "5.231.254.99:25565");
        assert!(!direct.picks_route());

        let proxy: Settings = serde_json::from_str(r#"{"connection_route":"proxy"}"#).unwrap();
        assert_eq!(proxy.server(), "193.84.3.56:25565");
        assert!(!proxy.picks_route());
    }
}
