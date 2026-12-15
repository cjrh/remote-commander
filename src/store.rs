use crate::Request;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

pub fn root() -> Result<PathBuf> {
    let dir = dirs::state_dir()
        .context("missing XDG state directory")?
        .join("remote-commander");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    Ok(dir)
}
pub fn open() -> Result<Connection> {
    let db = Connection::open(root()?.join("history.sqlite3"))?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch("PRAGMA secure_delete=ON;
    CREATE TABLE IF NOT EXISTS rules(id INTEGER PRIMARY KEY AUTOINCREMENT, command TEXT UNIQUE, project TEXT, ask INTEGER);
    CREATE TABLE IF NOT EXISTS log(id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER DEFAULT(unixepoch()), label TEXT, status TEXT, rule INTEGER);
    CREATE INDEX IF NOT EXISTS by_time ON log(ts);")?;
    prune(&db)?;
    Ok(db)
}
pub fn prune(db: &Connection) -> Result<()> {
    db.execute_batch("DELETE FROM log WHERE ts <= unixepoch()-28800;
        UPDATE log SET status='Expired' WHERE status IN ('Pending','Approved','Running') AND ts < unixepoch()-100;")?;
    Ok(())
}
#[derive(Clone, Debug)]
pub struct Rule {
    pub id: i64,
    pub command: String,
    pub project: String,
    pub ask: bool,
}
impl Rule {
    pub fn save(&self, db: &Connection) -> Result<()> {
        let words = shell_words::split(&self.command)?;
        let exe = Path::new(words.first().context("Enter a command")?);
        ensure!(
            exe.is_absolute() && exe.is_file(),
            "Use an absolute executable path"
        );
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            exe.metadata()?.permissions().mode() & 0o111 != 0,
            "File is not executable"
        );
        ensure!(
            self.project.is_empty()
                || Path::new(&self.project).is_absolute() && Path::new(&self.project).is_dir(),
            "Use an absolute project directory"
        );
        ensure!(
            !self.command.chars().any(char::is_control) && self.command.len() < 2048,
            "Invalid or oversized command"
        );
        let project = if self.project.is_empty() {
            String::new()
        } else {
            fs::canonicalize(&self.project)?
                .to_str()
                .context("Project must be UTF-8")?
                .to_owned()
        };
        let cmd = shell_words::join(words);
        db.execute("INSERT INTO rules(command,project,ask) VALUES(?,?,?) ON CONFLICT(command) DO UPDATE SET project=excluded.project,ask=excluded.ask",params![cmd,project,self.ask])?;
        Ok(())
    }
    pub fn resolve(&self, req: &Request) -> Option<Vec<String>> {
        if !self.project.is_empty() && !req.directory.starts_with(&self.project) {
            return None;
        }
        let mut words = shell_words::split(&self.command).ok()?;
        if words.len() != req.argv.len()
            || Path::new(words.first()?).file_name()?.to_str()? != req.argv.first()?
        {
            return None;
        }
        for (expected, actual) in words.iter_mut().zip(&req.argv).skip(1) {
            if expected == "{n}" {
                if !actual.bytes().all(|c| c.is_ascii_digit()) || actual.parse::<u32>().ok()? == 0 {
                    return None;
                }
                expected.clone_from(actual);
            } else if expected != actual {
                return None;
            }
        }
        Some(words)
    }
}
pub fn rules(db: &Connection) -> Result<Vec<Rule>> {
    let mut stmt =
        db.prepare("SELECT id,command,project,ask FROM rules ORDER BY ask DESC,id DESC")?;
    Ok(stmt
        .query_map([], |r| {
            Ok(Rule {
                id: r.get(0)?,
                command: r.get(1)?,
                project: r.get(2)?,
                ask: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: i64,
    pub time: String,
    pub label: String,
    pub status: String,
}
pub fn history(db: &Connection) -> Result<Vec<Entry>> {
    let mut stmt=db.prepare("SELECT id,time(ts,'unixepoch','localtime'),label,status FROM log ORDER BY status='Pending' DESC,id DESC LIMIT 300")?;
    Ok(stmt
        .query_map([], |r| {
            Ok(Entry {
                id: r.get(0)?,
                time: r.get(1)?,
                label: r.get(2)?,
                status: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Only check for new approvals while the window is hidden in the tray.
pub fn latest_pending() -> Result<i64> {
    let db = Connection::open_with_flags(
        root()?.join("history.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    Ok(db.query_row(
        "SELECT coalesce(max(id),0) FROM log WHERE status='Pending' AND ts > unixepoch()-60",
        [],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_arguments_only() {
        let r = Rule {
            id: 1,
            command: "/bin/gh pr view {n} --repo org/name".into(),
            project: "/project".into(),
            ask: true,
        };
        let mut req = Request {
            version: 1,
            directory: "/project/sub".into(),
            argv: shell_words::split("gh pr view 45 --repo org/name").unwrap(),
        };
        assert_eq!(r.resolve(&req).unwrap()[3], "45");
        for bad in ["-1", "0", "12;id", "--help", "1 2", "4294967296"] {
            req.argv[3] = bad.into();
            assert!(r.resolve(&req).is_none())
        }
        req.argv[3] = "5".into();
        req.directory = "/project-other".into();
        assert!(r.resolve(&req).is_none());
        req.directory = "/project".into();
        req.argv.push("--web".into());
        assert!(r.resolve(&req).is_none());
        req.argv = shell_words::split("gh auth token").unwrap();
        assert!(r.resolve(&req).is_none());
    }
}
