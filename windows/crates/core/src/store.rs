use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

use crate::Result;

const SCHEMA: u32 = 1;
const FILE_LIMIT: u64 = 256 * 1024;
pub const MAX_PAIRED: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[default]
    Unselected,
    Server,
    Client,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    Chinese,
    English,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub id: Uuid,
    pub name: String,
    pub role: Role,
    pub fingerprint: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    schema: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uses_host_name: Option<bool>,
    pub role: Role,
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub clipboard_enabled: bool,
    #[serde(default)]
    pub clipboard_files_enabled: bool,
    pub peers: Vec<Peer>,
    #[serde(default = "default_discovery_port")]
    pub discovery_port: u16,
    #[serde(default = "default_pairing_port")]
    pub pairing_port: u16,
    #[serde(default = "default_input_port")]
    pub input_port: u16,
    #[serde(default)]
    pub layout: crate::input::Layout,
}

impl Config {
    fn new(name: String) -> Self {
        Self {
            schema: SCHEMA,
            name,
            uses_host_name: Some(true),
            role: Role::Unselected,
            language: Language::default(),
            clipboard_enabled: false,
            clipboard_files_enabled: false,
            peers: Vec::new(),
            discovery_port: default_discovery_port(),
            pairing_port: default_pairing_port(),
            input_port: default_input_port(),
            layout: crate::input::Layout::default(),
        }
    }

    pub fn allow_pair(&self, peer: &Peer) -> Result<()> {
        if !matches!(
            (self.role, peer.role),
            (Role::Client, Role::Server) | (Role::Server, Role::Client)
        ) {
            return Err("设备角色不匹配，请分别选择主控端和接收端。".into());
        }
        if self.peers.iter().any(|p| {
            (p.id == peer.id && p.fingerprint != peer.fingerprint)
                || (p.id != peer.id && p.fingerprint == peer.fingerprint)
        }) {
            return Err("设备身份与已有配对不一致，请核实并移除旧配对。".into());
        }
        if self
            .configured_controller()
            .is_some_and(|known| known.id != peer.id)
            && self.role == Role::Client
        {
            return Err("接收端只能配对一台主控设备，请先移除旧主控设备。".into());
        }
        if self.peers.len() >= MAX_PAIRED && !self.peers.iter().any(|p| p.id == peer.id) {
            return Err("已达到配对设备上限。".into());
        }
        Ok(())
    }
    fn configured_controller(&self) -> Option<&Peer> {
        self.peers.iter().find(|peer| peer.role == Role::Server)
    }
}

fn default_discovery_port() -> u16 {
    crate::discovery::PORT
}
fn default_input_port() -> u16 {
    47835
}

fn default_pairing_port() -> u16 {
    crate::pairing::PORT
}

#[derive(Serialize, Deserialize)]
pub struct Identity {
    schema: u32,
    pub id: Uuid,
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let generated =
            rcgen::generate_simple_self_signed(vec![crate::pairing::SERVER_NAME.into()])?;
        Ok(Self {
            schema: SCHEMA,
            id: Uuid::new_v4(),
            cert: generated.cert.der().to_vec(),
            key: generated.key_pair.serialize_der(),
        })
    }

    pub fn cert(&self) -> CertificateDer<'static> {
        self.cert.clone().into()
    }

    pub fn key(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.key.clone()).into()
    }
}

pub fn fingerprint(cert: &[u8]) -> [u8; 32] {
    ring::digest::digest(&ring::digest::SHA256, cert)
        .as_ref()
        .try_into()
        .expect("SHA-256 digest length")
}

pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.chars().count() <= 32 && !name.chars().any(char::is_control)
}

pub struct Store {
    dir: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(dir: PathBuf) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(&dir)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("instance.lock"))?;
        lock.try_lock()
            .map_err(|e| format!("无法锁定本机数据目录，请确认只运行一个实例。({e})"))?;
        Ok(Self { dir, _lock: lock })
    }

    pub fn load(&self, initial_name: String) -> Result<(Config, Identity)> {
        let stored = read::<Config>(&self.dir.join("config.json"))?;
        let identity_path = self.dir.join("identity.json");
        let identity = match read::<Identity>(&identity_path)? {
            Some(identity)
                if identity.schema == SCHEMA
                    && !identity.id.is_nil()
                    && !identity.cert.is_empty()
                    && !identity.key.is_empty() =>
            {
                identity
            }
            Some(_) => return Err("设备身份文件无效或版本不受支持，请从备份恢复。".into()),
            None if stored.is_some() => return Err("设备身份文件缺失，请从备份恢复。".into()),
            None => {
                let identity = Identity::generate()?;
                write(&identity_path, &identity)?;
                identity
            }
        };
        let config = if let Some(config) = stored {
            if config.discovery_port < 1024
                || config.pairing_port < 1024
                || config.discovery_port == config.pairing_port
                || config.input_port < 1024
                || config.input_port == config.discovery_port
                || config.input_port == config.pairing_port
                || config.schema != SCHEMA
                || !valid_name(&config.name)
                || config.peers.len() > MAX_PAIRED
                || config.peers.iter().any(|p| {
                    !valid_name(&p.name)
                        || p.id == identity.id
                        || p.id.is_nil()
                        || p.role == Role::Unselected
                })
                || config
                    .peers
                    .iter()
                    .filter(|p| p.role == Role::Server)
                    .count()
                    > 1
                || config.peers.iter().enumerate().any(|(i, p)| {
                    config.peers[..i]
                        .iter()
                        .any(|other| other.id == p.id || other.fingerprint == p.fingerprint)
                })
            {
                return Err("配置文件无效或版本不受支持，请从备份恢复。".into());
            }
            let mut config = config;
            if config.uses_host_name == Some(true)
                || (config.uses_host_name.is_none()
                    && matches!(config.name.as_str(), "本机" | "Mac"))
            {
                config.name = initial_name;
                config.uses_host_name = Some(true);
            }
            config
        } else {
            let config = Config::new(initial_name);
            self.save(&config)?;
            config
        };
        Ok((config, identity))
    }

    pub fn save(&self, config: &Config) -> Result<()> {
        write(&self.dir.join("config.json"), config)
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(format!("文件超出大小限制：{}", path.display()).into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| format!("无法读取 {}，原文件已保留。({error})", path.display()).into())
}

fn write(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().expect("store directory"))?;
    serde_json::to_writer_pretty(&mut temp, data)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_preserves_identity_and_persisted_role_and_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let store = Store::open(path.clone()).unwrap();
        assert!(Store::open(path.clone()).is_err());
        let (mut config, identity) = store.load("Test".into()).unwrap();
        config.role = Role::Server;
        config.name = "Studio".into();
        config.uses_host_name = Some(false);
        store.save(&config).unwrap();
        drop(store);
        let (config, reloaded) = Store::open(path).unwrap().load("Other".into()).unwrap();
        assert_eq!(config.role, Role::Server);
        assert_eq!(config.name, "Studio");
        assert_eq!(reloaded.id, identity.id);
        assert_eq!(reloaded.cert(), identity.cert());
    }

    #[test]
    fn language_defaults_for_existing_configs_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        let (config, identity) = store.load("Studio".into()).unwrap();
        let mut legacy = serde_json::to_value(&config).unwrap();
        legacy.as_object_mut().unwrap().remove("language");
        write(&dir.path().join("config.json"), &legacy).unwrap();
        let (mut config, _) = store.load("Other".into()).unwrap();
        assert_eq!(config.language, Language::Chinese);
        config.language = Language::English;
        store.save(&config).unwrap();
        let (config, reloaded) = store.load("Other".into()).unwrap();
        assert_eq!(config.language, Language::English);
        assert_eq!(reloaded.id, identity.id);
    }

    #[test]
    fn clipboard_defaults_off_and_preserves_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        let (config, _) = store.load("Studio".into()).unwrap();
        assert!(!config.clipboard_enabled);
        assert!(!config.clipboard_files_enabled);
        let mut legacy = serde_json::to_value(&config).unwrap();
        legacy.as_object_mut().unwrap().remove("clipboard_enabled");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("clipboard_files_enabled");
        write(&dir.path().join("config.json"), &legacy).unwrap();
        let (mut config, _) = store.load("Studio".into()).unwrap();
        assert!(!config.clipboard_enabled);
        assert!(!config.clipboard_files_enabled);
        config.clipboard_enabled = true;
        store.save(&config).unwrap();
        assert!(store.load("Studio".into()).unwrap().0.clipboard_enabled);
    }

    #[test]
    fn broken_identity_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        store.load("Test".into()).unwrap();
        let path = dir.path().join("identity.json");
        fs::write(&path, b"corrupt").unwrap();
        assert!(store.load("Test".into()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"corrupt");
    }

    #[test]
    fn existing_device_cannot_replace_certificate_or_share_one_with_another_id() {
        let mut config = Config::new("Test".into());
        config.role = Role::Client;
        let peer = Peer {
            id: Uuid::new_v4(),
            name: "Server".into(),
            role: Role::Server,
            fingerprint: [1; 32],
        };
        config.peers.push(peer.clone());
        assert!(config.allow_pair(&peer).is_ok());
        let changed = Peer {
            fingerprint: [2; 32],
            ..peer.clone()
        };
        assert!(config.allow_pair(&changed).is_err());
        assert!(config
            .allow_pair(&Peer {
                id: Uuid::new_v4(),
                ..peer
            })
            .is_err());
    }
}
