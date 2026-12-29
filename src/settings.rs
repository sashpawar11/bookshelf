//! Tiny app-wide preferences file.

use serde::{Deserialize, Serialize};

use crate::store::{data_dir, write_atomic};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    /// None = follow the system appearance.
    #[serde(default)]
    pub dark: Option<bool>,
}

impl Settings {
    fn path() -> std::path::PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        std::fs::read(Self::path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = write_atomic(&Self::path(), &bytes);
        }
    }
}
