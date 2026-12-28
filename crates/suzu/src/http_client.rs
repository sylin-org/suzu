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
    let deadline = std::time::Instant::now() + timeout;
    let remaining = || {
        deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|d| !d.is_zero())
            .context("HTTP deadline elapsed")
    };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {clean_host}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    let mut pending = req.as_bytes();
    while !pending.is_empty() {
        stream.set_write_timeout(Some(remaining()?.min(Duration::from_secs(10))))?;
        let n = stream.write(pending)?;
        anyhow::ensure!(n != 0, "short HTTP request");
        pending = &pending[n..];
    }
    let mut decoder = ResponseDecoder::default();
    let mut body = Vec::new();
    let mut block = [0; 8192];
    while !decoder.done() {
        stream.set_read_timeout(Some(remaining()?))?;
        let n = stream.read(&mut block)?;
        if n == 0 {
            decoder.eof()?;
            break;
        }
        decoder.push(&block[..n], &mut body)?;
        anyhow::ensure!(body.len() <= MAX_BODY, "HTTP body exceeds limit");
    }
    Ok((
        decoder.status.context("missing HTTP status")?,
        String::from_utf8(body)?,
    ))
}

pub(crate) const MAX_BODY: usize = 4 * 1024 * 1024;

#[derive(Default)]
enum Framing {
    #[default]
    Headers,
    UntilClose,
    Length(usize),
    ChunkSize,
    Chunk(usize),
    Separator,
    End,
    Done,
}

/// The finite client and Pulse share the same bounded HTTP/1.x framing.
/// Consume bytes before decoding UTF-8: chunk boundaries can split a character.
#[derive(Default)]
pub(crate) struct ResponseDecoder {
    framing: Framing,
    pending: Vec<u8>,
    pub(crate) status: Option<u16>,
    pub(crate) event_stream: bool,
}
impl ResponseDecoder {
    pub(crate) fn done(&self) -> bool {
        matches!(self.framing, Framing::Done)
    }
    fn eof(&self) -> Result<()> {
        anyhow::ensure!(
            matches!(self.framing, Framing::UntilClose | Framing::Done),
            "incomplete HTTP response"
        );
        Ok(())
    }
    fn headers(&mut self) -> Result<()> {
        let mut lines = std::str::from_utf8(&self.pending)?.lines();
        let mut status = lines
            .next()
            .context("empty response")?
            .split_ascii_whitespace();
        anyhow::ensure!(
            matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")),
            "invalid HTTP response"
        );
        let code = status.next().context("missing HTTP status")?;
        anyhow::ensure!(
            code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()),
            "invalid status"
        );
        self.status = Some(code.parse()?);
        let mut length = None;
        let mut chunked = false;
        for line in lines.filter(|l| !l.is_empty()) {
            let (k, v) = line.split_once(':').context("invalid HTTP header")?;
            if k.eq_ignore_ascii_case("content-length") {
                anyhow::ensure!(length.is_none() && !chunked, "ambiguous HTTP length");
                let n = v.trim().parse::<usize>()?;
                anyhow::ensure!(n <= MAX_BODY, "oversized HTTP body");
                length = Some(n);
            } else if k.eq_ignore_ascii_case("transfer-encoding") {
                anyhow::ensure!(
                    length.is_none() && !chunked && v.trim().eq_ignore_ascii_case("chunked"),
                    "unsupported transfer encoding"
                );
                chunked = true;
            } else if k.eq_ignore_ascii_case("content-type") {
                self.event_stream = v
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("text/event-stream");
            }
        }
        self.framing = match length {
            Some(0) => Framing::Done,
            Some(n) => Framing::Length(n),
            None if chunked => Framing::ChunkSize,
            None => Framing::UntilClose,
        };
        Ok(())
    }
    pub(crate) fn push(&mut self, bytes: &[u8], body: &mut Vec<u8>) -> Result<()> {
        for &b in bytes {
            use Framing::*;
            match &mut self.framing {
                Headers => {
                    self.pending.push(b);
                    anyhow::ensure!(self.pending.len() <= 16384, "oversized HTTP headers");
                    if self.pending.ends_with(b"\r\n\r\n") || self.pending.ends_with(b"\n\n") {
                        self.headers()?;
                        self.pending.clear();
                    }
                }
                UntilClose => body.push(b),
                Length(n) | Chunk(n) => {
                    body.push(b);
                    *n -= 1;
                    if *n == 0 {
                        self.framing = if matches!(self.framing, Length(_)) {
                            Done
                        } else {
                            Separator
                        };
                    }
                }
                ChunkSize | Separator | End => {
                    self.pending.push(b);
                    anyhow::ensure!(self.pending.len() <= 1024, "oversized chunk metadata");
                    if b == b'\n' {
                        let line = std::str::from_utf8(&self.pending)?
                            .strip_suffix("\r\n")
                            .context("invalid chunk delimiter")?;
                        self.framing = if matches!(self.framing, ChunkSize) {
                            let size = line.split(';').next().unwrap_or("");
                            anyhow::ensure!(
                                !size.is_empty() && size.bytes().all(|b| b.is_ascii_hexdigit()),
                                "malformed chunk"
                            );
                            let n = usize::from_str_radix(size, 16)?;
                            anyhow::ensure!(n <= MAX_BODY, "oversized chunk");
                            if n == 0 { End } else { Chunk(n) }
                        } else {
                            anyhow::ensure!(
                                line.is_empty(),
                                "invalid chunk terminator or unsupported trailers"
                            );
                            if matches!(self.framing, End) {
                                Done
                            } else {
                                ChunkSize
                            }
                        };
                        self.pending.clear();
                    }
                }
                Done => bail!("extra HTTP response bytes"),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunk_boundaries_are_independent_of_text_and_socket_reads() {
        let wire=b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nx\xc3\r\n2\r\n\xa9y\r\n0\r\n\r\n";
        for split in 0..=wire.len() {
            let mut d = ResponseDecoder::default();
            let mut out = Vec::new();
            d.push(&wire[..split], &mut out).unwrap();
            d.push(&wire[split..], &mut out).unwrap();
            assert!(d.done());
            assert_eq!(out, "xéy".as_bytes());
        }
        for bad in [
            "Content-Length: 999999999",
            "Content-Length: 1\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: gzip",
        ] {
            assert!(
                ResponseDecoder::default()
                    .push(
                        format!("HTTP/1.1 200 OK\r\n{bad}\r\n\r\n").as_bytes(),
                        &mut Vec::new()
                    )
                    .is_err()
            );
        }
        let mut d = ResponseDecoder::default();
        d.push(
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nx",
            &mut Vec::new(),
        )
        .unwrap();
        assert!(d.eof().is_err());
    }
}
