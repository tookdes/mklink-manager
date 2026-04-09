use crate::link_ops::LinkType;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkEntry {
    pub link_path: String,
    pub target_path: String,
    pub link_type: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkStore {
    #[serde(default)]
    pub link: Vec<LinkEntry>,
}

impl LinkStore {
    pub fn new() -> Self {
        LinkStore { link: Vec::new() }
    }
}

impl LinkEntry {
    pub fn new(link_path: &str, target_path: &str, link_type: LinkType) -> Self {
        let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        LinkEntry {
            link_path: link_path.to_string(),
            target_path: target_path.to_string(),
            link_type: link_type.as_str().to_string(),
            created_at: now,
            note: String::new(),
        }
    }

    pub fn parsed_link_type(&self) -> Option<LinkType> {
        LinkType::from_str(&self.link_type)
    }
}

fn store_path() -> PathBuf {
    let appdata = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(appdata).join("mklink-manager")
}

fn store_file() -> PathBuf {
    store_path().join("links.toml")
}

pub fn load() -> io::Result<LinkStore> {
    let path = store_file();
    if !path.exists() {
        return Ok(LinkStore::new());
    }
    let content = fs::read_to_string(&path)?;
    let store: LinkStore = toml::from_str(&content).map_err(|e| {
        io::Error::new(io::ErrorKind::InvalidData, format!("TOML parse error: {}", e))
    })?;
    Ok(store)
}

pub fn save(store: &LinkStore) -> io::Result<()> {
    let dir = store_path();
    if !dir.exists() {
        fs::create_dir_all(&dir)?;
    }
    let content = toml::to_string_pretty(store).map_err(|e| {
        io::Error::new(
            io::ErrorKind::Other,
            format!("TOML serialize error: {}", e),
        )
    })?;

    let header = "# mklink-manager 链接映射文件\n\
                  # 自动生成 - 可手动编辑\n\n";
    fs::write(store_file(), format!("{}{}", header, content))
}

pub fn add_entry(entry: LinkEntry) -> io::Result<()> {
    let mut store = load()?;
    // Avoid duplicates by link_path
    store.link.retain(|e| e.link_path != entry.link_path);
    store.link.push(entry);
    save(&store)
}

pub fn remove_entry(link_path: &str) -> io::Result<()> {
    let mut store = load()?;
    store.link.retain(|e| e.link_path != link_path);
    save(&store)
}

pub fn merge_scan_results(results: &[crate::scanner::ScanResult]) -> io::Result<usize> {
    let mut store = load()?;
    let mut added = 0usize;
    for r in results {
        if !store.link.iter().any(|e| e.link_path == r.link_path) {
            store.link.push(LinkEntry {
                link_path: r.link_path.clone(),
                target_path: r.target_path.clone(),
                link_type: r.link_type.as_str().to_string(),
                created_at: chrono::Local::now()
                    .format("%Y-%m-%dT%H:%M:%S")
                    .to_string(),
                note: "扫描导入".to_string(),
            });
            added += 1;
        }
    }
    save(&store)?;
    Ok(added)
}

pub fn store_file_path() -> String {
    store_file().to_string_lossy().to_string()
}
