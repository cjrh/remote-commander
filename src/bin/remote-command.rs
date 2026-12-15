use anyhow::{Context, Result};
use remote_commander::*;
use std::{io::Write, process::ExitCode, time::Duration};
use tokio::{net::UnixStream, time::timeout};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match timeout(Duration::from_secs(110), run()).await {
        Ok(Ok(code)) => code,
        Ok(Err(err)) => {
            eprintln!("remote-command: {err:#}");
            ExitCode::from(125)
        }
        Err(_) => {
            eprintln!("remote-command: timed out");
            ExitCode::from(124)
        }
    }
}
async fn run() -> Result<ExitCode> {
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string().ok().context("arguments must be UTF-8"))
        .collect::<Result<_>>()?;
    if args.is_empty() || args[0] == "--help" {
        println!(
            "Usage: remote-command PROGRAM [ARGS...]\nOnly commands permitted in Remote Commander can run."
        );
        return Ok(ExitCode::from(if args.is_empty() { 2 } else { 0 }));
    }
    let req = Request {
        version: 1,
        directory: std::env::current_dir()?,
        argv: args,
    };
    let mut stream = UnixStream::connect(socket()).await.with_context(|| {
        format!(
            "cannot connect to {}. Start the server and check the socket mount",
            socket().display()
        )
    })?;
    send(&mut stream, &req, REQUEST_LIMIT).await?;
    let reply: Reply = receive(&mut stream, RESPONSE_LIMIT).await?;
    std::io::stdout().write_all(&reply.stdout)?;
    std::io::stderr().write_all(&reply.stderr)?;
    Ok(ExitCode::from(u8::try_from(reply.code)?))
}
