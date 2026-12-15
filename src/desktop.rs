//! Installs a launcher and icon for the running AppImage, so desktops such as GNOME
//! show the app's icon in the dock and app grid. Runs on every start and rewrites the
//! files only when they differ, which keeps the launcher pointing at a moved AppImage.
//! Needs packaging/remote-commander.desktop (with `Exec=remote-commander`) and
//! packaging/remote-commander.svg. Call `desktop::integrate()` first thing in `main`.
//! See reference/packaging.md, "AppImage self-integration".

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs, io};

const DESKTOP: &str = include_str!("../packaging/remote-commander.desktop");
const ICON: &str = include_str!("../packaging/remote-commander.svg");

pub(crate) fn integrate() {
    // The AppImage runtime sets APPIMAGE to the image's absolute path.
    let Some(appimage) = env::var_os("APPIMAGE").map(PathBuf::from) else {
        return;
    };
    let Some(data) = data_home() else {
        return;
    };
    if let Err(error) = install(&data, &appimage) {
        eprintln!("Could not install the desktop launcher: {error}");
    }
}

fn data_home() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")))
}

fn install(data: &Path, appimage: &Path) -> io::Result<()> {
    let path = appimage
        .to_str()
        .ok_or_else(|| io::Error::other("the AppImage path is not valid UTF-8"))?;
    let theme = data.join("icons/hicolor");
    if write_if_changed(&theme.join("scalable/apps/remote-commander.svg"), ICON)? {
        // GTK and GNOME Shell trust the theme's icon-theme.cache, which may not list
        // this icon, unless the theme folder is newer than the cache.
        fs::File::open(&theme)?.set_modified(SystemTime::now())?;
    }
    write_if_changed(
        &data.join("applications/remote-commander.desktop"),
        &desktop_entry(path),
    )?;
    Ok(())
}

fn desktop_entry(appimage: &str) -> String {
    DESKTOP
        .lines()
        .map(|line| match line {
            "Exec=remote-commander" => format!(
                "TryExec={}\nExec={}",
                appimage.replace('\\', "\\\\"),
                quote_exec(appimage)
            ),
            line => line.to_owned(),
        })
        .map(|line| line + "\n")
        .collect()
}

/// Quotes a path as one Exec argument, per the Desktop Entry Specification.
fn quote_exec(path: &str) -> String {
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            // Escaped once for the argument, then each backslash again for the string value.
            '"' | '`' | '$' => quoted.extend(['\\', '\\', c]),
            '\\' => quoted.push_str(r"\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Returns whether the file changed.
fn write_if_changed(path: &Path, contents: &str) -> io::Result<bool> {
    if fs::read(path).is_ok_and(|current| current == contents.as_bytes()) {
        return Ok(false);
    }
    let dir = path.parent().expect("launcher paths have a parent");
    fs::create_dir_all(dir)?;
    // Rename into place so the desktop never reads a partial file.
    let staged = dir.join(format!(".remote-commander-{}.tmp", std::process::id()));
    fs::write(&staged, contents)?;
    fs::rename(&staged, path).inspect_err(|_| {
        let _ = fs::remove_file(&staged);
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_points_at_appimage() {
        let entry = desktop_entry("/home/me/Apps/My App.AppImage");
        assert!(entry.contains("\nTryExec=/home/me/Apps/My App.AppImage\n"));
        assert!(entry.contains("\nExec=\"/home/me/Apps/My App.AppImage\"\n"));
        assert!(!entry.contains("Exec=remote-commander"));
    }

    #[test]
    fn exec_escapes_reserved_characters() {
        assert_eq!(quote_exec(r#"/a"b$c`d\e%f"#), r#""/a\\"b\\$c\\`d\\\\e%%f""#);
    }

    #[test]
    fn rewrites_only_changed_files() {
        let dir = env::temp_dir().join(format!(
            "remote-commander-desktop-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let theme = dir.join("icons/hicolor");
        fs::create_dir_all(&theme).unwrap();
        let old = SystemTime::UNIX_EPOCH;
        fs::File::open(&theme).unwrap().set_modified(old).unwrap();
        install(&dir, Path::new("/opt/a.AppImage")).unwrap();
        assert!(fs::metadata(&theme).unwrap().modified().unwrap() > old);
        let entry = dir.join("applications/remote-commander.desktop");
        assert!(
            fs::read_to_string(&entry)
                .unwrap()
                .contains("Exec=\"/opt/a.AppImage\"")
        );
        assert!(
            dir.join("icons/hicolor/scalable/apps/remote-commander.svg")
                .is_file()
        );

        install(&dir, Path::new("/opt/b.AppImage")).unwrap();
        assert!(
            fs::read_to_string(&entry)
                .unwrap()
                .contains("Exec=\"/opt/b.AppImage\"")
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
