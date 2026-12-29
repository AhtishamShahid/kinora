//! Where the app keeps the user's data: a directory of its own, or that of the Electron app it began
//! as a rewrite of, if there is one, so that its decks, settings and database open unchanged.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const NAME: &str = "Kinora";
/// The Electron app's `productName`, which Electron names the directory after.
const ELECTRON_NAME: &str = "Presenton Open Source";

/// The data directory in the user's directory for application data, made private.
pub fn directory(config_dir: &Path) -> Result<PathBuf> {
    let own = config_dir.join(NAME);
    let electron = config_dir.join(ELECTRON_NAME);
    let dir = if !own.exists() && electron.exists() { electron } else { own };
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    // Fails for a directory of another user. On Windows the profile is private already.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).with_context(|| format!("{} is not yours", dir.display()))?;
    }
    Ok(dir)
}

/// The port of the last launch. Kept because the web view files what the UI remembers under the
/// address including the port.
pub struct Port(PathBuf);

impl Port {
    pub fn new(data: &Path) -> Self {
        Self(data.join("desktop-port"))
    }

    pub fn read(&self) -> Option<u16> {
        std::fs::read_to_string(&self.0).ok()?.trim().parse().ok()
    }

    pub fn write(&self, port: u16) {
        if let Err(e) = std::fs::write(&self.0, port.to_string()) {
            tracing::warn!("{}: {e}", self.0.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_is_private_and_the_port_kept() {
        let root = std::env::temp_dir().join(format!("kinora-desktop-{}", std::process::id()));
        let dir = directory(&root).expect("directory");
        assert_eq!(dir, root.join("Kinora"));
        let electron = root.join("old").join("Presenton Open Source");
        std::fs::create_dir_all(&electron).expect("directory");
        assert_eq!(directory(&root.join("old")).expect("directory"), electron);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&dir).expect("metadata").permissions().mode() & 0o777, 0o700);
        }
        let port = Port::new(&dir);
        assert_eq!(port.read(), None);
        port.write(40123);
        assert_eq!(port.read(), Some(40123));
        std::fs::remove_dir_all(root).expect("remove");
    }
}
