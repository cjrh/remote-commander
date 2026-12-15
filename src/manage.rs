use crate::store::{self, Entry, Rule};
use anyhow::{Context, Result, ensure};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const SOCKET: &str = "remote-commander.socket";
const SERVICE: &str = "remote-commander.service";
#[derive(Clone, Debug)]
pub enum Action {
    Poll,
    Install,
    Start,
    Stop,
    Save(Rule),
    Deny(String),
    RemoveDenial(i64),
    Delete(i64),
    ToggleApproval(Rule),
    Decide(i64, store::Decision),
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub installed: bool,
    pub active: Result<bool, String>,
    pub rules: Vec<Rule>,
    pub denials: Vec<store::Denial>,
    pub history: Vec<Entry>,
    pub filter: String,
    pub notice: Option<String>,
}
fn ctl(args: &[&str]) -> Result<String> {
    let out = Command::new("/usr/bin/systemctl")
        .arg("--user")
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "systemctl {} failed. {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
fn active() -> Result<bool> {
    Ok(ctl(&["show", "-p", "ActiveState", "--value", SOCKET])? == "active")
}
fn replace(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().context("missing parent")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
fn install(bin: &Path, units: &Path) -> Result<()> {
    let source = std::env::current_exe()?.parent().unwrap().to_owned();
    let client = fs::read(source.join("remote-command"))
        .context("Missing client. Build all binaries with cargo build")?;
    let server = fs::read(source.join("remote-command-server"))
        .context("Missing server. Build all binaries with cargo build")?;
    let running = active()?;
    replace(&bin.join("remote-command"), &client, 0o755)?;
    replace(&bin.join("remote-command-server"), &server, 0o755)?;
    replace(
        &units.join(SERVICE),
        include_bytes!("../packaging/remote-commander.service"),
        0o644,
    )?;
    replace(
        &units.join(SOCKET),
        include_bytes!("../packaging/remote-commander.socket"),
        0o644,
    )?;
    ctl(&["daemon-reload"])?;
    if running {
        ctl(&["restart", SERVICE])?;
    }
    Ok(())
}
pub fn perform(action: Action, filter: String) -> Result<Snapshot> {
    let bin = dirs::home_dir().context("Missing HOME")?.join(".local/bin");
    let units = dirs::config_dir()
        .context("Missing XDG config")?
        .join("systemd/user");
    let mut db = store::open()?;
    let notice = match action {
        Action::Poll => None,
        Action::Install => {
            install(&bin, &units)?;
            Some("Installed both helpers in ~/.local/bin and reloaded the user units.")
        }
        Action::Start => {
            ctl(&["start", SOCKET, SERVICE])?;
            Some("Server started.")
        }
        Action::Stop => {
            ctl(&["stop", SOCKET, SERVICE])?;
            db.execute("UPDATE log SET status='Interrupted' WHERE status IN ('Approved','Running','Pending')",[])?;
            Some("Server stopped.")
        }
        Action::Deny(pattern) => {
            store::Denial::save(&db, &pattern)?;
            Some("Global deny rule saved. Make sure the server is up to date.")
        }
        Action::RemoveDenial(id) => {
            db.execute("DELETE FROM denials WHERE id=?", [id])?;
            Some("Deny rule removed.")
        }
        Action::Save(r) => {
            r.save(&db)?;
            Some("Permission saved. New requests use it immediately.")
        }
        Action::Delete(id) => {
            db.execute("DELETE FROM rules WHERE id=?", [id])?;
            Some("Permission removed.")
        }
        Action::ToggleApproval(rule) => {
            store::toggle_approval(&db, &rule)?;
            Some("Permission updated for future requests.")
        }
        Action::Decide(id, decision) => {
            store::decide(&mut db, id, decision)?;
            None
        }
    };
    let installed = units.join(SOCKET).is_file()
        && units.join(SERVICE).is_file()
        && bin.join("remote-command-server").is_file()
        && bin.join("remote-command").is_file();
    Ok(Snapshot {
        installed,
        active: active().map_err(|e| e.to_string()),
        rules: store::rules(&db)?,
        denials: store::denials(&db)?,
        history: store::history(&db, &filter)?,
        filter,
        notice: notice.map(str::to_owned),
    })
}
