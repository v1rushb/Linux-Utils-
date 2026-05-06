use anyhow::{anyhow, Context, Result};
use directories::ProjectDirs;
use std::env;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub db_path: PathBuf,
    pub socket_path: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self> {
        let project_dirs = ProjectDirs::from("dev", "OpenCode", "fastclip")
            .ok_or_else(|| anyhow!("failed to resolve XDG directories"))?;

        let data_dir = project_dirs.data_local_dir().to_path_buf();
        let runtime_base = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| project_dirs.cache_dir().to_path_buf());
        let runtime_dir = runtime_base.join("fastclip");

        Ok(Self {
            db_path: data_dir.join("history.sqlite3"),
            socket_path: runtime_dir.join("fastclip.sock"),
            data_dir,
            runtime_dir,
        })
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("failed to create {}", self.data_dir.display()))?;
        fs::create_dir_all(&self.runtime_dir)
            .with_context(|| format!("failed to create {}", self.runtime_dir.display()))?;
        Ok(())
    }
}
