//! Putting the four bridge programs where a bastion host can keep pointing
//! at them, and telling whether the copies there are still this build's.
//! Plain file system work, blocking, for a background thread.
//!
//! The programs are deployed to `bridge` in ShellAs's data directory rather
//! than beside `shellas.exe`: that folder keeps its path when ShellAs is
//! upgraded, installed elsewhere, moved, or run as an AppImage, so the client
//! path typed into the bastion never has to change. Since the deployed copies
//! no longer sit beside `shellas.exe`, they find it through `shellas.txt`,
//! which this module writes beside them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::t;

/// The folder in the data directory that the bastion points at.
pub const FOLDER: &str = "bridge";

/// Names the ShellAs the deployed programs start, one line, beside them.
pub const POINTER_FILE: &str = "shellas.txt";

/// The version the deployed copies came from.
const VERSION_FILE: &str = "bridge.version";

/// One of the programs a bastion launches in place of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BridgeClient {
    Xshell,
    Putty,
    SecureCrt,
    SecureNetTerm,
}

impl BridgeClient {
    /// In the order the settings page lists them.
    pub const ALL: [BridgeClient; 4] = [
        BridgeClient::Xshell,
        BridgeClient::Putty,
        BridgeClient::SecureCrt,
        BridgeClient::SecureNetTerm,
    ];

    /// The file's stem, which the bridge reads to pick the dialect.
    pub fn key(self) -> &'static str {
        match self {
            Self::Xshell => "xshell",
            Self::Putty => "putty",
            Self::SecureCrt => "securecrt",
            Self::SecureNetTerm => "securenetterm",
        }
    }

    /// The client it stands in for, as its vendor spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Xshell => "Xshell",
            Self::Putty => "PuTTY",
            Self::SecureCrt => "SecureCRT",
            Self::SecureNetTerm => "SecureNetTerm",
        }
    }

    /// The file name on this system: `xshell.exe` on Windows, `xshell`
    /// elsewhere.
    pub fn program(self) -> String {
        format!("{}{}", self.key(), std::env::consts::EXE_SUFFIX)
    }
}

/// Where the programs are deployed to, where the package keeps its copies,
/// and the ShellAs and version they belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgePaths {
    /// The fixed folder a bastion points at: `bridge` in the data directory.
    pub folder: PathBuf,
    /// The ShellAs the entries start, written into [`POINTER_FILE`]. Inside
    /// an AppImage this is the AppImage itself, which outlives the mount.
    pub shellas: PathBuf,
    /// Where this build's copies are: the `bridge` folder beside the
    /// program when the package has one, its own folder otherwise.
    pub source: PathBuf,
    /// The version of this build.
    pub version: String,
}

impl BridgePaths {
    /// The real locations, or `None` where there is no program to deploy
    /// from (a test binary, for one).
    pub fn system() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let source = if dir.join(FOLDER).is_dir() {
            dir.join(FOLDER)
        } else {
            dir.to_path_buf()
        };
        let appimage = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .filter(|path| cfg!(target_os = "linux") && path.is_file());
        Some(Self {
            folder: crate::app::data_dir().join(FOLDER),
            shellas: appimage.unwrap_or(exe),
            source,
            version: crate::update::build_info::VERSION.to_owned(),
        })
    }

    /// Where one client's program goes.
    pub fn program(&self, client: BridgeClient) -> PathBuf {
        self.folder.join(client.program())
    }
}

/// What is in [`BridgePaths::folder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeStatus {
    /// Nothing deployed, and the package has the copies to deploy.
    Missing,
    /// The copies are this build's and point at this ShellAs.
    Installed,
    /// The copies are there but from another build, or they start a ShellAs
    /// that is no longer here.
    Outdated {
        /// The version the copies came from, when it is known.
        version: Option<String>,
        /// Whether the pointer is not this ShellAs's.
        moved: bool,
    },
    /// The package has no copies to deploy: a build made without the bridge
    /// programs.
    Unavailable,
}

pub fn bridge_status(paths: &BridgePaths) -> BridgeStatus {
    let deployed = BridgeClient::ALL
        .iter()
        .all(|client| paths.program(*client).is_file());
    if deployed {
        let version = fs::read_to_string(paths.folder.join(VERSION_FILE))
            .ok()
            .map(|version| version.trim().to_string())
            .filter(|version| !version.is_empty());
        let moved = pointer_in(&paths.folder) != Some(paths.shellas.clone());
        if version.as_deref() == Some(paths.version.as_str()) && !moved {
            BridgeStatus::Installed
        } else {
            BridgeStatus::Outdated { version, moved }
        }
    } else if BridgeClient::ALL
        .iter()
        .all(|client| paths.source.join(client.program()).is_file())
    {
        BridgeStatus::Missing
    } else {
        BridgeStatus::Unavailable
    }
}

/// Copy the programs into the folder a bastion points at, replacing what an
/// older build left there, and record where ShellAs is and which build they
/// are.
pub fn install_bridge(paths: &BridgePaths) -> io::Result<()> {
    fs::create_dir_all(&paths.folder)?;
    for client in BridgeClient::ALL {
        let from = paths.source.join(client.program());
        if !from.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                t!("settings.bridge.source_missing", path = from.display()).to_string(),
            ));
        }
        fs::copy(&from, paths.program(client))?;
    }
    fs::write(
        paths.folder.join(POINTER_FILE),
        format!("{}\n", paths.shellas.display()),
    )?;
    fs::write(
        paths.folder.join(VERSION_FILE),
        format!("{}\n", paths.version),
    )?;
    Ok(())
}

/// Take the deployed programs and their two notes away. Anything else in
/// the folder stays, and so does the folder while it holds something.
pub fn remove_bridge(paths: &BridgePaths) -> io::Result<()> {
    for client in BridgeClient::ALL {
        remove_file(&paths.program(client))?;
    }
    remove_file(&paths.folder.join(POINTER_FILE))?;
    remove_file(&paths.folder.join(VERSION_FILE))?;
    // Fails while the folder holds anything else, which is the point.
    let _ = fs::remove_dir(&paths.folder);
    Ok(())
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The ShellAs a folder's [`POINTER_FILE`] names, when it names one that is
/// still there. The bridge programs use it to start ShellAs from a folder
/// that is not the program's own.
pub(super) fn pointer_in(folder: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(folder.join(POINTER_FILE)).ok()?;
    let path = PathBuf::from(text.lines().next()?.trim());
    path.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{
        BridgeClient, BridgePaths, BridgeStatus, bridge_status, install_bridge, pointer_in,
        remove_bridge,
    };

    fn paths(root: &std::path::Path) -> BridgePaths {
        let source = root.join("package").join("bridge");
        fs::create_dir_all(&source).unwrap();
        for client in BridgeClient::ALL {
            fs::write(source.join(client.program()), "binary").unwrap();
        }
        let shellas = root.join("app").join("shellas");
        fs::create_dir_all(shellas.parent().unwrap()).unwrap();
        fs::write(&shellas, "binary").unwrap();
        BridgePaths {
            folder: root.join("data").join("bridge"),
            shellas,
            source,
            version: "1.0.0".into(),
        }
    }

    #[test]
    fn the_programs_install_tell_when_they_are_old_and_come_off_again() {
        let root = tempfile::tempdir().unwrap();
        let paths = paths(root.path());
        assert_eq!(bridge_status(&paths), BridgeStatus::Missing);

        install_bridge(&paths).unwrap();
        assert_eq!(bridge_status(&paths), BridgeStatus::Installed);
        for client in BridgeClient::ALL {
            assert_eq!(fs::read_to_string(paths.program(client)).unwrap(), "binary");
        }
        assert_eq!(
            pointer_in(&paths.folder).as_deref(),
            Some(paths.shellas.as_path())
        );

        // A copy of another build.
        fs::write(paths.folder.join("bridge.version"), "0.9.0\n").unwrap();
        assert_eq!(
            bridge_status(&paths),
            BridgeStatus::Outdated {
                version: Some("0.9.0".into()),
                moved: false,
            }
        );
        install_bridge(&paths).unwrap();
        assert_eq!(bridge_status(&paths), BridgeStatus::Installed);

        // ShellAs moved since the deployment.
        fs::write(
            paths.folder.join("shellas.txt"),
            "/somewhere/else/shellas\n",
        )
        .unwrap();
        assert_eq!(
            bridge_status(&paths),
            BridgeStatus::Outdated {
                version: Some("1.0.0".into()),
                moved: true,
            }
        );
        install_bridge(&paths).unwrap();

        remove_bridge(&paths).unwrap();
        assert_eq!(bridge_status(&paths), BridgeStatus::Missing);
        assert!(!paths.folder.exists());
        // Removing what is not there is not an error.
        remove_bridge(&paths).unwrap();
    }

    #[test]
    fn anything_else_in_the_folder_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let paths = paths(root.path());
        install_bridge(&paths).unwrap();
        let keep = paths.folder.join("notes.txt");
        fs::write(&keep, "mine").unwrap();

        remove_bridge(&paths).unwrap();
        assert_eq!(bridge_status(&paths), BridgeStatus::Missing);
        assert!(keep.exists());
        assert_eq!(fs::read_dir(&paths.folder).unwrap().count(), 1);
    }

    #[test]
    fn a_package_without_the_programs_says_it_cannot_deploy() {
        let root = tempfile::tempdir().unwrap();
        let paths = paths(root.path());
        for client in BridgeClient::ALL {
            fs::remove_file(paths.source.join(client.program())).unwrap();
        }
        assert_eq!(bridge_status(&paths), BridgeStatus::Unavailable);
        let error = install_bridge(&paths).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(error.to_string().contains("xshell"));

        // One program missing is no better than none.
        fs::write(paths.source.join(BridgeClient::Putty.program()), "binary").unwrap();
        assert_eq!(bridge_status(&paths), BridgeStatus::Unavailable);
    }
}
