use remote_commander::store::{Denial, HISTORY_ROW_LIMIT, Rule, history, prune};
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
    let first = root.join("first");
    let second = root.join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let mut activate = Command::new("systemd-socket-activate");
    activate
        .arg("-l")
        .arg(&socket)
        .arg("-E")
        .arg(format!("XDG_STATE_HOME={}", root.display()));
    if Path::new("/usr/bin/fish").is_file() {
        // Only Fish knows about these directories. A greeting must not pollute PATH.
        fs::create_dir(root.join("fish")).unwrap();
        fs::write(
            root.join("fish/config.fish"),
            "echo greeting\nset -gx PATH $HOME/first $HOME/second /usr/bin /bin\n",
        )
        .unwrap();
        activate
            .arg("-E")
            .arg(format!("HOME={}", root.display()))
            .arg("-E")
            .arg(format!("XDG_CONFIG_HOME={}", root.display()))
            .arg("-E")
            .arg("REMOTE_COMMAND_PATH_SHELL=/usr/bin/fish")
            .arg("-E")
            .arg("PATH=/usr/bin:/bin");
    } else {
        activate.arg("-E").arg(format!(
            "PATH={}:{}:/usr/bin:/bin",
            first.display(),
            second.display()
        ));
    }
    let _server = Service(
        activate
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
    // A pre-upgrade rule must still limit arguments.
    db.execute(
        "INSERT INTO rules(command,project,ask) VALUES(?, '', 0)",
        ["/usr/bin/printf '%s' 'literal $HOME' {n}"],
    )
    .unwrap();
    let out = run(&["printf", "%s", "literal $HOME", "42"]);
    assert_eq!(out.stdout, b"literal $HOME42");
    assert_eq!(
        run(&["printf", "%s", "literal $HOME", "--help"])
            .status
            .code(),
        Some(126)
    );
    save("false", false);
    assert_eq!(run(&["false"]).status.code(), Some(1));
    save("pwd", true);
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

    save("print?", false);
    assert_eq!(
        run(&["printf", "%s", "two words", "$HOME"]).stdout,
        b"two words$HOME"
    );
    assert_eq!(run(&["/usr/bin/printf", "hello"]).status.code(), Some(126));
    Denial::save(&db, "echo auth status *").unwrap();
    save("echo", false);
    for args in [
        vec!["echo", "auth", "status"],
        vec!["echo", "auth", "status", "one", "two"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(126));
        assert!(String::from_utf8_lossy(&out.stderr).contains("blocked by deny rule"));
        assert!(out.stdout.is_empty());
    }
    assert!(run(&["echo", "auth status"]).status.success());
    assert!(run(&["echo", "auth", "status-other"]).status.success());
    Denial::save(&db, "echo exact").unwrap();
    assert_eq!(run(&["echo", "exact"]).status.code(), Some(126));
    assert!(run(&["echo", "exact", "more"]).status.success());
    assert!(Denial::save(&db, "echo * more").is_err());
    Denial::save(&db, "pw? blocked *").unwrap();
    assert_eq!(run(&["pwd", "blocked"]).status.code(), Some(126));
    assert_eq!(run(&["echo", "one", "two"]).stdout, b"one two\n");
    assert_eq!(run(&["echo"]).stdout, b"\n");
    save("future-*", false);
    assert_eq!(run(&["future-tool"]).status.code(), Some(127));
    std::os::unix::fs::symlink("/usr/bin/false", second.join("future-tool")).unwrap();
    assert_eq!(run(&["future-tool"]).status.code(), Some(1));
    std::os::unix::fs::symlink("/usr/bin/true", first.join("future-tool")).unwrap();
    assert!(run(&["future-tool"]).status.success());
    // Children must never inherit the systemd activation socket.
    save("test", false);
    assert_eq!(
        run(&["test", "-S", "/proc/self/fd/3"]).status.code(),
        Some(1)
    );

    save("yes", false);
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
    Denial::save(&db, "pwd").unwrap();
    db.execute(
        "UPDATE log SET status='Approved' WHERE status='Pending'",
        [],
    )
    .unwrap();
    assert_eq!(client.wait().unwrap().code(), Some(126));
    assert_eq!(history(&db, "").unwrap()[0].status, "Revoked");
    db.execute("DELETE FROM denials WHERE pattern='pwd'", [])
        .unwrap();
    let mut client = cli(root).arg("pwd").spawn().unwrap();
    wait_for(|| history(&db, "").unwrap()[0].status == "Pending");
    db.execute_batch(
        "BEGIN IMMEDIATE;
        DELETE FROM rules WHERE command='pwd';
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

    // Review persists the exact linked rule and approves the current call.
    use remote_commander::store::{Decision, decide, rules, toggle_approval};
    save("tru?", true);
    let mut manager = Connection::open(&db_path).unwrap();
    let mut client = cli(root).args(["true", "first"]).spawn().unwrap();
    wait_for(|| {
        history(&db, "")
            .unwrap()
            .first()
            .is_some_and(|e| e.status == "Pending")
    });
    let entry = history(&db, "").unwrap().remove(0);
    let rule = rules(&manager)
        .unwrap()
        .into_iter()
        .find(|r| r.command == "tru?")
        .unwrap();
    assert_eq!(entry.rule, Some(rule.id));
    let mut stale = rule.clone();
    stale.project.clear();
    assert!(decide(&mut manager, entry.id, Decision::Always(stale)).is_err());
    assert_eq!(history(&db, "").unwrap()[0].status, "Pending");
    decide(&mut manager, entry.id, Decision::Always(rule.clone())).unwrap();
    assert!(client.wait().unwrap().success());
    drop(manager);
    let saved = rules(&db)
        .unwrap()
        .into_iter()
        .find(|r| r.id == rule.id)
        .unwrap();
    assert!(!saved.ask);
    assert_eq!(saved.project, rule.project);
    assert_eq!(saved.command, rule.command);
    assert!(run(&["true", "second"]).status.success());
    toggle_approval(&db, &saved).unwrap();
    let mut manager = Connection::open(&db_path).unwrap();
    assert!(decide(&mut manager, entry.id, Decision::Always(rule.clone())).is_err());
    assert!(rules(&db).unwrap().iter().any(|r| r.id == rule.id && r.ask));

    // An older pending request stays visible even across a full page of history.
    db.execute(
        "INSERT INTO log(label,status) VALUES('waiting','Pending')",
        [],
    )
    .unwrap();
    let pending = db.last_insert_rowid();
    db.execute_batch(
        "INSERT INTO log(label,status) VALUES('Older 100%_match','Exit 77');
        INSERT INTO log(ts,label,status) VALUES(unixepoch()-28801,'Expired 100%_match','Exit 77');",
    )
    .unwrap();
    db.execute_batch(
        "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<350)
        INSERT INTO log(label,status) SELECT 'finished','Exit 0' FROM seq;",
    )
    .unwrap();
    let entries = history(&db, "").unwrap();
    assert_eq!(entries.len(), 50);
    assert_eq!(entries[0].id, pending);
    assert_eq!(entries[1].id, db.last_insert_rowid());
    assert_eq!(entries[49].id, db.last_insert_rowid() - 48);
    assert_eq!(history(&db, "finished").unwrap().len(), 50);
    for query in ["100%_MATCH", "exit 77"] {
        let matches = history(&db, query).unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].id, pending);
        assert_eq!(matches[1].label, "Older 100%_match");
    }
    assert_eq!(history(&db, "unrelated query").unwrap().len(), 1);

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
