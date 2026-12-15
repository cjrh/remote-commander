use anyhow::{Context, Result, ensure};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::{Pid, getuid},
};
use remote_commander::{store::Selection, *};
use rusqlite::{TransactionBehavior, params};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    os::{fd::FromRawFd, unix::process::ExitStatusExt},
    path::Component,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    time::{sleep, timeout},
};

// Only the host service can select the search path. Never send request data to Fish.
async fn host_path() -> Result<OsString> {
    let path = match std::env::var_os("REMOTE_COMMAND_PATH_SHELL") {
        Some(shell) if std::path::Path::new(&shell).is_file() => {
            let mut cmd = tokio::process::Command::new(shell);
            cmd.args(["-ic", r"builtin printf '\0%s\0' (string join : -- $PATH)"])
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let out = timeout(Duration::from_secs(5), cmd.output())
                .await
                .context("Fish PATH lookup timed out")??;
            ensure!(out.status.success(), "Fish PATH lookup failed");
            // Ignore interactive greetings before the NUL-delimited value.
            let value = out
                .stdout
                .split(|b| *b == 0)
                .nth(1)
                .context("Fish returned no PATH")?;
            OsStr::from_bytes(value).to_owned()
        }
        _ => std::env::var_os("PATH").context("Missing service PATH")?,
    };
    let path = std::env::join_paths(std::env::split_paths(&path).filter(|dir| dir.is_absolute()))?;
    ensure!(!path.is_empty(), "No absolute directories on host PATH");
    Ok(path)
}

#[tokio::main(worker_threads = 4)]
async fn main() -> Result<()> {
    ensure!(
        std::env::var("LISTEN_PID").ok() == Some(std::process::id().to_string())
            && std::env::var("LISTEN_FDS").as_deref() == Ok("1"),
        "Start via remote-commander.socket"
    );
    // systemd hands ownership of its one listening socket to this process at fd 3.
    let listener = unsafe { std::os::unix::net::UnixListener::from_raw_fd(3) };
    // Activation descriptors survive exec. Keep only a close-on-exec copy
    // before accepting any requests or spawning host programs.
    let private_listener = listener.try_clone()?;
    drop(listener);
    let listener = private_listener;
    listener.set_nonblocking(true)?;
    let listener = UnixListener::from_std(listener)?;
    let db = store::open()?;
    db.execute(
        "UPDATE log SET status='Interrupted' WHERE status IN ('Running','Approved','Pending')",
        [],
    )?;
    drop(db);
    let path = Arc::new(host_path().await?);
    let limit = Arc::new(Semaphore::new(8));
    let mut timer = tokio::time::interval(Duration::from_secs(60));
    loop {
        tokio::select! {
            _=timer.tick()=>{store::open()?;}
            conn=listener.accept()=>{
                let (mut io,_)=conn?;
                if io.peer_cred()?.uid()!=getuid().as_raw(){continue}
                let Ok(permit)=limit.clone().try_acquire_owned() else {continue};
                let path = path.clone();
                tokio::spawn(async move{
                    let _permit=permit;
                    let reply=match timeout(Duration::from_secs(3),receive::<Request>(&mut io,REQUEST_LIMIT)).await {
                        Ok(Ok(req))=>handle(req,&mut io,&path).await.unwrap_or_else(|e|{eprintln!("Request failed: {e}");Reply::error(125,"broker failed")}),
                        _=>Reply::error(125,"invalid request")
                    };
                    let _=timeout(Duration::from_secs(5),send(&mut io,&reply,RESPONSE_LIMIT)).await;
                });
            }
        }
    }
}

async fn handle(req: Request, io: &mut UnixStream, path: &OsStr) -> Result<Reply> {
    let mut db = store::open()?;
    let valid = req.version == 1
        && req.directory.is_absolute()
        && !req
            .directory
            .components()
            .any(|c| c == Component::ParentDir);
    let (id, rule, words) = {
        // Serialize the policy check and claim with edits from the manager.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let selected = if valid {
            store::select_rule(&tx, &req)?
        } else {
            Selection::Unmatched
        };
        let Selection::Matched(rule, words) = selected else {
            let (label, message) = if matches!(selected, Selection::Denied) {
                (shell_words::join(&req.argv), "blocked by deny rule")
            } else {
                ("Unmatched request".to_owned(), "no matching permission")
            };
            tx.execute("INSERT INTO log(label,status) VALUES(?,'Denied')", [label])?;
            tx.commit()?;
            return Ok(Reply::error(126, message));
        };
        let label = shell_words::join(&words);
        tx.execute(
            "INSERT INTO log(label,status,rule) VALUES(?,?,?)",
            params![label, if rule.ask { "Pending" } else { "Running" }, rule.id],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        (id, rule, words)
    };
    if rule.ask {
        let mut buf = [0];
        let pending = &mut db;
        let decision = timeout(Duration::from_secs(60), async move {
            loop {
                tokio::select! {
                    _=io.read(&mut buf)=>return Ok::<_,anyhow::Error>("Disconnected".to_string()),
                    _=sleep(Duration::from_millis(250))=>{}
                }
                let status: String =
                    pending.query_row("SELECT status FROM log WHERE id=?", [id], |r| r.get(0))?;
                if status != "Pending" {
                    return Ok(status);
                }
            }
        })
        .await
        .unwrap_or_else(|_| Ok("Expired".into()))?;
        if decision != "Approved" {
            db.execute("UPDATE log SET status=? WHERE id=?", params![decision, id])?;
            return Ok(Reply::error(126, "approval denied or expired"));
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Resolve in priority order again, including any newly added rules.
        let current = matches!(store::select_rule(&tx, &req)?, Selection::Matched(current, w) if current.id == rule.id && w == words);
        if !current {
            tx.execute(
                "UPDATE log SET status='Revoked' WHERE id=? AND status='Approved'",
                [id],
            )?;
            tx.commit()?;
            return Ok(Reply::error(126, "permission revoked"));
        }
        let claimed = tx.execute("UPDATE log SET status='Running' WHERE id=? AND status='Approved' AND ts > unixepoch()-60", [id])?;
        if claimed == 0 {
            tx.execute(
                "UPDATE log SET status='Expired' WHERE id=? AND status='Approved'",
                [id],
            )?;
            tx.commit()?;
            return Ok(Reply::error(126, "approval no longer valid"));
        }
        tx.commit()?;
    }
    let reply = execute(&words, path).await.unwrap_or_else(|e| {
        eprintln!("Invocation {id}: {e}");
        Reply::error(125, "command failed to start or exceeded output limit")
    });
    db.execute(
        "UPDATE log SET status=? WHERE id=?",
        params![format!("Exit {}", reply.code), id],
    )?;
    Ok(reply)
}

async fn bounded(reader: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut data = vec![];
    reader
        .take(OUTPUT_LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .await?;
    ensure!(data.len() <= OUTPUT_LIMIT, "output too large");
    Ok(data)
}
async fn execute(words: &[String], path: &OsStr) -> Result<Reply> {
    // Ignore caller environment, stdin and working tree, including repository-local helpers.
    let mut cmd = tokio::process::Command::new(&words[0]);
    cmd.args(&words[1..])
        .current_dir("/")
        .env_clear()
        .env("PATH", path)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1");
    for key in [
        "HOME",
        "USER",
        "LANG",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "XDG_DATA_HOME",
        "DBUS_SESSION_BUS_ADDRESS",
        "GH_CONFIG_DIR",
        "SSH_AUTH_SOCK",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let child = cmd
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Reply::error(
                127,
                "command or interpreter not found on host",
            ));
        }
        other => other?,
    };
    let pid = Pid::from_raw(child.id().context("missing pid")? as i32);
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let result = timeout(Duration::from_secs(30), async {
        let (stdout, stderr) = tokio::try_join!(bounded(stdout), bounded(stderr))?;
        let status = child.wait().await?;
        Ok::<_, anyhow::Error>(Reply {
            stdout,
            stderr,
            code: status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        })
    })
    .await;
    if matches!(result, Ok(Ok(_))) {
        return result.unwrap();
    }
    let _ = killpg(pid, Signal::SIGKILL);
    let _ = child.wait().await;
    result.unwrap_or_else(|_| Ok(Reply::error(124, "command timed out")))
}
