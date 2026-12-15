//! A single bounded request and reply per local connection.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const REQUEST_LIMIT: usize = 16384;
pub const OUTPUT_LIMIT: usize = 1024 * 1024;
pub const RESPONSE_LIMIT: usize = 9 * OUTPUT_LIMIT;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u8,
    pub directory: PathBuf,
    pub argv: Vec<String>,
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Reply {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
impl Reply {
    pub fn error(code: i32, message: &str) -> Self {
        Self {
            code,
            stdout: vec![],
            stderr: format!("remote-command: {message}\n").into_bytes(),
        }
    }
}
pub fn socket() -> PathBuf {
    dirs::runtime_dir()
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", nix::unistd::getuid())))
        .join("remote-commander/control.sock")
}
pub async fn receive<T: serde::de::DeserializeOwned>(
    io: &mut (impl AsyncRead + Unpin),
    max: usize,
) -> Result<T> {
    let len = io.read_u32().await? as usize;
    ensure!(len <= max, "message too large");
    let mut bytes = vec![0; len];
    io.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub async fn send(
    io: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
    max: usize,
) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= max, "message too large");
    io.write_u32(bytes.len() as u32).await?;
    io.write_all(&bytes).await?;
    Ok(())
}
pub mod store;
