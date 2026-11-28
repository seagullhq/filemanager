//! Local sync folders of installed cloud clients, listed as places.
//!
//! These are ordinary folders on disk, so they need no web API and no app
//! registration. A folder is listed only when it exists. The cloud web
//! services themselves are not used.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudProvider {
    OneDrive,
    Dropbox,
    GoogleDrive,
}

/// A sync folder shown as a place in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudPlace {
    pub provider: CloudProvider,
    pub name: String,
    pub path: PathBuf,
}

/// The inputs that place detection reads. [`CloudEnv::current`] fills it from the system.
#[derive(Clone, Debug, Default)]
pub struct CloudEnv {
    /// Environment variables that name OneDrive folders.
    pub vars: Vec<(String, String)>,
    /// The user profile folder.
    pub home: Option<PathBuf>,
    /// The roaming application data folder, where Dropbox keeps `info.json`.
    pub app_data: Option<PathBuf>,
    /// Drive roots such as `G:\`, where Google Drive for desktop can mount "My Drive".
    pub drive_roots: Vec<PathBuf>,
}

impl CloudEnv {
    /// The values of this computer.
    pub fn current() -> Self {
        let names = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];
        let vars = names
            .iter()
            .filter_map(|name| {
                std::env::var(name)
                    .ok()
                    .map(|value| (name.to_string(), value))
            })
            .collect();
        let drive_roots = if cfg!(windows) {
            ('D'..='Z')
                .map(|letter| PathBuf::from(format!("{letter}:\\")))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            vars,
            home: dirs::home_dir(),
            app_data: dirs::config_dir(),
            drive_roots,
        }
    }
}

/// The sync folders that exist for the given environment.
pub fn find_places(env: &CloudEnv) -> Vec<CloudPlace> {
    let mut places: Vec<CloudPlace> = Vec::new();
    let mut add = |provider: CloudProvider, name: String, path: PathBuf| {
        if is_dir(&path) && !places.iter().any(|p| p.path == path) {
            places.push(CloudPlace {
                provider,
                name,
                path,
            });
        }
    };

    for (_, value) in &env.vars {
        let path = PathBuf::from(value);
        let name = folder_name(&path, "OneDrive");
        add(CloudProvider::OneDrive, name, path);
    }
    if let Some(home) = &env.home {
        let path = home.join("OneDrive");
        add(CloudProvider::OneDrive, "OneDrive".into(), path);
    }

    if let Some(app_data) = &env.app_data {
        for (name, path) in dropbox_folders(&app_data.join("Dropbox").join("info.json")) {
            add(CloudProvider::Dropbox, name, path);
        }
    }
    if let Some(home) = &env.home {
        add(
            CloudProvider::Dropbox,
            "Dropbox".into(),
            home.join("Dropbox"),
        );
        add(
            CloudProvider::GoogleDrive,
            "Google Drive".into(),
            home.join("Google Drive"),
        );
    }

    for root in &env.drive_roots {
        add(
            CloudProvider::GoogleDrive,
            "Google Drive".into(),
            root.join("My Drive"),
        );
    }

    places
}

/// The sync folders of the current computer.
pub fn find_current_places() -> Vec<CloudPlace> {
    find_places(&CloudEnv::current())
}

/// Reads the Dropbox client file. It names the personal and the business folder.
fn dropbox_folders(info_file: &Path) -> Vec<(String, PathBuf)> {
    let Ok(text) = std::fs::read_to_string(info_file) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let mut folders = Vec::new();
    for (key, name) in [("personal", "Dropbox"), ("business", "Dropbox (Business)")] {
        if let Some(path) = value
            .get(key)
            .and_then(|account| account.get("path"))
            .and_then(|p| p.as_str())
        {
            folders.push((name.to_string(), PathBuf::from(path)));
        }
    }
    folders
}

fn folder_name(path: &Path, fallback: &str) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| fallback.to_string())
}

fn is_dir(path: &Path) -> bool {
    path.is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("fm-cloud-{tag}-{nonce}"))
    }

    #[test]
    fn finds_existing_sync_folders_only() {
        let root = temp_root("found");
        let home = root.join("home");
        let app_data = root.join("appdata");
        let onedrive = root.join("OneDrive - Contoso");
        let dropbox = root.join("dropbox");
        let drive_root = root.join("drive-g");
        for dir in [
            &home,
            &app_data.join("Dropbox"),
            &onedrive,
            &dropbox,
            &drive_root.join("My Drive"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let info = serde_json::json!({
            "personal": {"path": dropbox.display().to_string()},
            "business": {"path": root.join("missing").display().to_string()},
        });
        std::fs::write(app_data.join("Dropbox").join("info.json"), info.to_string()).unwrap();

        let env = CloudEnv {
            vars: vec![
                ("OneDriveCommercial".into(), onedrive.display().to_string()),
                ("OneDrive".into(), root.join("gone").display().to_string()),
            ],
            home: Some(home.clone()),
            app_data: Some(app_data),
            drive_roots: vec![drive_root.clone(), root.join("nothing")],
        };
        let places = find_places(&env);

        let names: Vec<(CloudProvider, &str)> = places
            .iter()
            .map(|p| (p.provider, p.name.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                (CloudProvider::OneDrive, "OneDrive - Contoso"),
                (CloudProvider::Dropbox, "Dropbox"),
                (CloudProvider::GoogleDrive, "Google Drive"),
            ]
        );
        assert_eq!(places[2].path, drive_root.join("My Drive"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_dropbox_file_gives_nothing() {
        let env = CloudEnv {
            app_data: Some(temp_root("no-such-folder")),
            ..CloudEnv::default()
        };
        assert!(find_places(&env).is_empty());
    }
}
