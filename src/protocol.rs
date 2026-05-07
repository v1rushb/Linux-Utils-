use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;

use crate::model::HistoryItem;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Ping,
    List { limit: usize },
    Select { id: i64 },
    SelectSlot { slot: u8 },
    ExpandSnippet { trigger: String },
    SetClipboard { target: String, data: Vec<u8> },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Pong,
    Ok,
    List { items: Vec<HistoryItem> },
    Error { message: String },
}

pub fn send_request(socket_path: &Path, request: &Request) -> Result<Response> {
    let mut stream = UnixStream::connect(socket_path)
        .with_context(|| format!("failed to connect to {}", socket_path.display()))?;
    write_json_line(&mut stream, request)?;
    stream.shutdown(Shutdown::Write)?;

    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line)?;

    if line.trim().is_empty() {
        return Err(anyhow!("daemon returned an empty response"));
    }

    let response = serde_json::from_str::<Response>(&line)?;
    Ok(response)
}

pub fn read_request(stream: UnixStream) -> Result<(UnixStream, Request)> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let request = serde_json::from_str::<Request>(&line)?;
    Ok((reader.into_inner(), request))
}

pub fn write_response(stream: &mut UnixStream, response: &Response) -> Result<()> {
    write_json_line(stream, response)
}

fn write_json_line<T: Serialize>(stream: &mut UnixStream, value: &T) -> Result<()> {
    let mut payload = serde_json::to_vec(value)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;
    Ok(())
}
