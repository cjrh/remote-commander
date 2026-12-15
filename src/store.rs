use crate::Request;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub const HISTORY_ROW_LIMIT: i64 = 10_000;

pub fn root() -> Result<PathBuf> {
    let dir = dirs::state_dir()
        .context("missing XDG state directory")?
        .join("remote-commander");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}
pub fn open() -> Result<Connection> {
    let path = root()?.join("history.sqlite3");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let db = Connection::open(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch("PRAGMA secure_delete=ON;
    CREATE TABLE IF NOT EXISTS rules(id INTEGER PRIMARY KEY AUTOINCREMENT, command TEXT UNIQUE, project TEXT, ask INTEGER);
    CREATE TABLE IF NOT EXISTS denials(id INTEGER PRIMARY KEY AUTOINCREMENT, pattern TEXT NOT NULL UNIQUE);
    CREATE TABLE IF NOT EXISTS log(id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER DEFAULT(unixepoch()), label TEXT, status TEXT, rule INTEGER);
    CREATE INDEX IF NOT EXISTS by_time ON log(ts);
    CREATE INDEX IF NOT EXISTS activity_order ON log((status='Pending') DESC,id DESC);
    CREATE INDEX IF NOT EXISTS in_flight ON log(ts) WHERE status IN ('Pending','Approved','Running');
    CREATE TRIGGER IF NOT EXISTS cap_log AFTER INSERT ON log BEGIN
        DELETE FROM log WHERE id <= NEW.id-10000 AND status NOT IN ('Pending','Approved','Running');
    END;")?;
    prune(&db)?;
    Ok(db)
}
pub fn prune(db: &Connection) -> Result<()> {
    db.execute_batch("DELETE FROM log WHERE ts <= unixepoch()-28800;
        UPDATE log SET status='Expired' WHERE status IN ('Pending','Approved','Running') AND ts < unixepoch()-100;
        DELETE FROM log WHERE id <= (SELECT coalesce(max(id),0)-10000 FROM log)
            AND status NOT IN ('Pending','Approved','Running');")?;
    Ok(())
}
#[derive(Clone, Debug)]
pub struct Rule {
    pub id: i64,
    pub command: String,
    pub project: String,
    pub ask: bool,
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !matches!(name, "." | "..")
        && !name.contains('/')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl Rule {
    pub fn save(&self, db: &Connection) -> Result<()> {
        ensure!(
            valid_name(&self.command),
            "Enter one command name or wildcard, without paths or arguments"
        );
        glob::Pattern::new(&self.command)?;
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
        db.execute(
            "INSERT INTO rules(command,project,ask) VALUES(?,?,?)
             ON CONFLICT(command) DO UPDATE SET project=excluded.project,ask=excluded.ask",
            params![self.command, project, self.ask],
        )?;
        Ok(())
    }
    pub fn resolve(&self, req: &Request) -> Option<Vec<String>> {
        if !self.project.is_empty() && !req.directory.starts_with(&self.project) {
            return None;
        }
        // Previously saved absolute paths retain their original argument constraints.
        if self.command.contains('/') {
            return self.resolve_exact(req);
        }
        let name = req.argv.first()?;
        (valid_name(name) && glob::Pattern::new(&self.command).ok()?.matches(name))
            .then(|| req.argv.clone())
    }
    fn resolve_exact(&self, req: &Request) -> Option<Vec<String>> {
        let mut words = shell_words::split(&self.command).ok()?;
        if words.len() != req.argv.len()
            || Path::new(words.first()?).file_name()?.to_str()? != req.argv.first()?
        {
            return None;
        }
        for (expected, actual) in words.iter_mut().zip(&req.argv).skip(1) {
            if expected == "{n}" {
                if actual.len() > 10
                    || !actual.bytes().all(|c| c.is_ascii_digit())
                    || actual.parse::<u32>().ok()? == 0
                {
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
#[derive(Clone, Debug)]
pub struct Denial {
    pub id: i64,
    pub pattern: String,
}

impl Denial {
    pub fn save(db: &Connection, pattern: &str) -> Result<()> {
        ensure!(
            pattern.len() < 2048 && !pattern.chars().any(char::is_control),
            "Invalid or oversized deny pattern"
        );
        let words: Vec<_> = pattern.split_whitespace().collect();
        ensure!(
            words.first().is_some_and(|name| valid_name(name)),
            "Enter a command name or wildcard"
        );
        glob::Pattern::new(words[0])?;
        for (i, word) in words.iter().enumerate().skip(1) {
            ensure!(
                (*word == "*" && i + 1 == words.len())
                    || !word.contains(['*', '?', '[', ']', '\\', '"', '\'']),
                "Use literal argument words and an optional final *"
            );
        }
        db.execute(
            "INSERT INTO denials(pattern) VALUES(?) ON CONFLICT(pattern) DO NOTHING",
            [words.join(" ")],
        )?;
        Ok(())
    }

    fn matches(&self, argv: &[String]) -> Result<bool> {
        let Some((name, args)) = argv.split_first() else {
            return Ok(false);
        };
        let mut words = self.pattern.split_whitespace();
        if !glob::Pattern::new(words.next().context("Empty deny pattern")?)?.matches(name) {
            return Ok(false);
        }
        // A bare command covers all arguments. Otherwise compare whole argv entries.
        let mut expected = words.peekable();
        if expected.peek().is_none() {
            return Ok(true);
        }
        let mut actual = args.iter();
        for word in expected {
            if word == "*" {
                return Ok(true);
            }
            if actual.next().map(String::as_str) != Some(word) {
                return Ok(false);
            }
        }
        Ok(actual.next().is_none())
    }
}

pub fn denials(db: &Connection) -> Result<Vec<Denial>> {
    let mut stmt = db.prepare("SELECT id,pattern FROM denials ORDER BY id DESC")?;
    Ok(stmt
        .query_map([], |r| {
            Ok(Denial {
                id: r.get(0)?,
                pattern: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub enum Selection {
    Unmatched,
    Denied,
    Matched(Rule, Vec<String>),
}

pub fn select_rule(db: &Connection, req: &Request) -> Result<Selection> {
    for rule in rules(db)? {
        if let Some(words) = rule.resolve(req) {
            // Only a positive match can reach the final, global deny filter.
            for denial in denials(db)? {
                if denial.matches(&req.argv)? {
                    return Ok(Selection::Denied);
                }
            }
            return Ok(Selection::Matched(rule, words));
        }
    }
    Ok(Selection::Unmatched)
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
    pub rule: Option<i64>,
}
#[derive(Clone, Debug)]
pub enum Decision {
    Deny,
    Once,
    Always(Rule),
}

pub fn toggle_approval(db: &Connection, rule: &Rule) -> Result<()> {
    let changed = db.execute(
        "UPDATE rules SET ask=? WHERE id=? AND command=? AND project=? AND ask=?",
        params![!rule.ask, rule.id, rule.command, rule.project, rule.ask],
    )?;
    ensure!(
        changed == 1,
        "Permission changed or removed. Review it again."
    );
    Ok(())
}

pub fn decide(db: &mut Connection, id: i64, decision: Decision) -> Result<()> {
    let tx = db.transaction()?;
    let status = if matches!(decision, Decision::Deny) {
        "Denied"
    } else {
        "Approved"
    };
    let changed = tx.execute(
        "UPDATE log SET status=? WHERE id=? AND status='Pending' AND ts > unixepoch()-60",
        params![status, id],
    )?;
    ensure!(changed == 1, "Request expired or already handled");
    if let Decision::Always(rule) = decision {
        let linked: Option<i64> =
            tx.query_row("SELECT rule FROM log WHERE id=?", [id], |r| r.get(0))?;
        ensure!(rule.ask && linked == Some(rule.id), "Permission mismatch");
        toggle_approval(&tx, &rule)?;
    }
    tx.commit()?;
    Ok(())
}

pub const ACTIVITY_LIMIT: i64 = 50;

pub fn history(db: &Connection, filter: &str) -> Result<Vec<Entry>> {
    // Pending approvals stay visible regardless of the search and count toward the cap.
    let mut stmt = db.prepare(
        "SELECT id,time(ts,'unixepoch','localtime'),label,status,rule FROM log
         WHERE ts > unixepoch()-28800
           AND (status='Pending' OR ?1='' OR instr(lower(label || ' ' || status), lower(?1)) > 0)
         ORDER BY status='Pending' DESC,id DESC LIMIT ?2",
    )?;
    Ok(stmt
        .query_map(params![filter, ACTIVITY_LIMIT], |r| {
            Ok(Entry {
                id: r.get(0)?,
                time: r.get(1)?,
                label: r.get(2)?,
                status: r.get(3)?,
                rule: r.get(4)?,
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
        "SELECT coalesce(max(id),0) FROM log WHERE (status='Pending')=1 AND ts > unixepoch()-60",
        [],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patterns_match_only_incoming_names() {
        let rule = Rule {
            id: 1,
            command: "gh-*".into(),
            project: String::new(),
            ask: true,
        };
        let mut req = Request {
            version: 1,
            directory: "/".into(),
            argv: vec!["gh-future".into(), "two words".into()],
        };
        assert_eq!(rule.resolve(&req).unwrap(), req.argv);
        for bad in [
            "gh",
            "gh-* extra",
            "gh-../tool",
            "./gh-tool",
            "/bin/true",
            "",
        ] {
            req.argv[0] = bad.into();
            assert!(rule.resolve(&req).is_none());
        }
    }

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
        for bad in [
            "-1",
            "0",
            "12;id",
            "--help",
            "1 2",
            "4294967296",
            "00000000001",
        ] {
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
