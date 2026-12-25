//! Small blocking transport shared by the CLI and setup. The local API returns
//! length-delimited bodies and supports Connection: close.
use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

pub fn request(
    host: &str,
    method: &str,
    path: &str,
    payload: &str,
    content_type: &str,
    connect: Duration,
    timeout: Duration,
) -> Result<(u16, String)> {
    use std::net::ToSocketAddrs;
    let clean_host = host.trim_start_matches("http://").trim_end_matches('/');
    let addr = clean_host
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
        .with_context(|| format!("invalid suzu address '{clean_host}'"))?;
    let mut stream = TcpStream::connect_timeout(&addr, connect).with_context(|| {
        format!("could not connect to suzu at {clean_host} — is `suzu serve` running?")
    })?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout.min(Duration::from_secs(10))))?;

    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {clean_host}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes())?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let Some((head, resp_body)) = text.split_once("\r\n\r\n") else {
        bail!("malformed HTTP response from {clean_host}");
    };
    let status_code: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(500);
    Ok((status_code, resp_body.to_owned()))
}
