use remote_commander::store::{HISTORY_ROW_LIMIT, Rule, history, prune};
use rusqlite::Connection;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Output},
    thread::sleep,
    time::Duration,
};

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn wait_for(mut check: impl FnMut() -> bool) {
    for _ in 0..150 {
        if check() {
            return;
        }
        sleep(Duration::from_millis(30))
    }
    panic!("timed out waiting for broker")
}
fn cli(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_remote-command"));
    c.current_dir(root).env("XDG_RUNTIME_DIR", root);
    c
}
#[test]
fn live_client_server() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("remote-commander")).unwrap();
    let socket = root.join("remote-commander/control.sock");
    let _server = Service(
        Command::new("systemd-socket-activate")
            .arg("-l")
            .arg(&socket)
            .arg("-E")
            .arg(format!("XDG_STATE_HOME={}", root.display()))
            .arg(env!("CARGO_BIN_EXE_remote-command-server"))
            .spawn()
            .unwrap(),
    );
    wait_for(|| socket.exists());
    let run = |args: &[&str]| -> Output { cli(root).args(args).output().unwrap() };
    assert_eq!(run(&["gh", "auth", "token"]).status.code(), Some(126));
    let db_path = root.join("remote-commander/history.sqlite3");
    let db = Connection::open(&db_path).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(&db_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let save = |command: &str, ask| {
        Rule {
            id: 0,
            command: command.into(),
            project: root.display().to_string(),
            ask,
        }
        .save(&db)
        .unwrap()
    };
    save("/usr/bin/printf '%s' 'literal $HOME' {n}", false);
    let out = run(&["printf", "%s", "literal $HOME", "42"]);
    assert_eq!(out.stdout, b"literal $HOME42");
    assert_eq!(
        run(&["printf", "%s", "literal $HOME", "--help"])
            .status
            .code(),
        Some(126)
    );
    save("/usr/bin/false", false);
    assert_eq!(run(&["false"]).status.code(), Some(1));
    save("/usr/bin/pwd", true);
    for (answer, code) in [("Approved", 0), ("Denied", 126)] {
        let mut client = cli(root);
        let child = client
            .arg("pwd")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        wait_for(|| {
            db.execute("UPDATE log SET status=? WHERE status='Pending'", [answer])
                .unwrap()
                == 1
        });
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code));
        if code == 0 {
            assert_eq!(out.stdout, b"/\n")
        }
    }
    db.execute(
        "UPDATE log SET ts=unixepoch()-28801 WHERE status='Denied'",
        [],
    )
    .unwrap();
    prune(&db).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM log", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 3);

    // Children must never inherit the systemd activation socket.
    save("/usr/bin/test -S /proc/self/fd/3", false);
    assert_eq!(
        run(&["test", "-S", "/proc/self/fd/3"]).status.code(),
        Some(1)
    );

    save("/usr/bin/yes", false);
    let out = run(&["yes"]);
    assert_eq!(out.status.code(), Some(125));
    assert!(out.stdout.is_empty());

    let mut client = cli(root).arg("pwd").spawn().unwrap();
    wait_for(|| {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM log WHERE status='Pending')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    });
    db.execute_batch(
        "BEGIN IMMEDIATE;
        DELETE FROM rules WHERE command='/usr/bin/pwd';
        UPDATE log SET status='Approved' WHERE status='Pending';
        COMMIT;",
    )
    .unwrap();
    assert_eq!(client.wait().unwrap().code(), Some(126));
    assert_eq!(
        db.query_row(
            "SELECT status FROM log ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "Revoked"
    );

    // An older pending request stays visible even across a full page of history.
    db.execute(
        "INSERT INTO log(label,status) VALUES('waiting','Pending')",
        [],
    )
    .unwrap();
    let pending = db.last_insert_rowid();
    db.execute_batch(
        "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<350)
        INSERT INTO log(label,status) SELECT 'finished','Exit 0' FROM seq;",
    )
    .unwrap();
    let entries = history(&db).unwrap();
    assert_eq!(entries.len(), 300);
    assert_eq!(entries[0].id, pending);
    assert_eq!(entries[1].id, db.last_insert_rowid());
    assert_eq!(entries[299].id, db.last_insert_rowid() - 298);

    db.execute_batch(
        "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<10100)
        INSERT INTO log(label,status) SELECT 'finished','Exit 0' FROM seq;",
    )
    .unwrap();
    let row_count: i64 = db
        .query_row("SELECT count(*) FROM log", [], |row| row.get(0))
        .unwrap();
    assert!(
        row_count <= HISTORY_ROW_LIMIT + 8,
        "history grew to {row_count} rows"
    );
    assert_eq!(
        db.query_row("SELECT status FROM log WHERE id=?", [pending], |row| row
            .get::<_, String>(
            0
        ))
        .unwrap(),
        "Pending"
    );
}
