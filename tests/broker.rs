use remote_commander::store::{Rule, prune};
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
            .arg("--now")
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
    let db = Connection::open(root.join("remote-commander/history.sqlite3")).unwrap();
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
}
