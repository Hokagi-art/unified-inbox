//! A very small WebSocket client: one TLS connection, one upgrade, then text frames.
//!
//! The relay's socket carries one sentence - "there is something new" - and nothing else, so this
//! needs exactly what that requires: a masked-frame writer, a reader that answers pings, and a
//! close path that says why. A full WebSocket library would be several times this size, would bring
//! its own TLS stack, and would still be talking to the one server this project controls.
//!
//! TLS is rustls with the same provider the rest of the app already links (ring), so the app does
//! not grow a second crypto stack. ALPN is pinned to `http/1.1`: an upgrade over HTTP/2 is not a
//! thing, and Cloudflare would happily negotiate h2 otherwise.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The GUID RFC 6455 appends to the client key when it computes the accept value.
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// How long a TCP connect or a TLS handshake may take before the attempt is called failed.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long the relay has to answer the upgrade request.
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(15);

/// The largest frame this client will accept. The relay never sends more than a short JSON line; a
/// frame larger than this is not a socket message and is treated as a broken connection rather than
/// buffered.
const MAX_FRAME: usize = 64 * 1024;

/// What one read produced.
pub enum Read {
    /// A text frame.
    Text(String),
    /// The connection answered a control ping.
    Pong,
    /// Nothing arrived inside the time allowed. The connection is not known to be broken.
    Idle,
}

/// One open WebSocket to the relay.
pub struct Socket {
    stream: tokio_rustls::client::TlsStream<TcpStream>,
    /// Bytes read from the socket that belong to frames not yet parsed.
    buffer: Vec<u8>,
}

impl Socket {
    /// Open a socket to `relay_url` (an `https://` base URL) at `path`, presenting `token`.
    pub async fn connect(relay_url: &str, path: &str, token: &str) -> Result<Socket, String> {
        let (host, port) = split_url(relay_url)?;
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_config()?));
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|error| format!("{host} is not a usable server name: {error}"))?;

        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port)))
            .await
            .map_err(|_| format!("connecting to {host}:{port} took longer than 15s"))?
            .map_err(|error| format!("connecting to {host}:{port} failed: {error}"))?;
        let _ = tcp.set_nodelay(true);

        let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, tcp))
            .await
            .map_err(|_| format!("the TLS handshake with {host} took longer than 15s"))?
            .map_err(|error| format!("the TLS handshake with {host} failed: {error}"))?;

        let mut key_bytes = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut key_bytes);
        let key = base64::engine::general_purpose::STANDARD.encode(key_bytes);
        let request = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Authorization: Bearer {token}\r\n\
             User-Agent: unified-inbox-android\r\n\
             \r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|error| format!("sending the upgrade request failed: {error}"))?;
        stream
            .flush()
            .await
            .map_err(|error| format!("sending the upgrade request failed: {error}"))?;

        // The answer's headers, and nothing after them: whatever follows the blank line is already
        // frames and is kept.
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        let end = loop {
            if let Some(index) = find(&buffer, b"\r\n\r\n") {
                break index + 4;
            }
            if buffer.len() > 16 * 1024 {
                return Err("the relay's answer to the upgrade is too long to be an upgrade".to_owned());
            }
            let read = tokio::time::timeout(UPGRADE_TIMEOUT, stream.read(&mut chunk))
                .await
                .map_err(|_| "the relay did not answer the upgrade in 15s".to_owned())?
                .map_err(|error| format!("reading the upgrade answer failed: {error}"))?;
            if read == 0 {
                return Err("the relay closed the connection during the upgrade".to_owned());
            }
            buffer.extend_from_slice(&chunk[..read]);
        };

        let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
        let status = head.lines().next().unwrap_or_default().trim().to_owned();
        if !status.contains(" 101") {
            return Err(format!("the relay refused the socket: {status}"));
        }
        let expected = base64::engine::general_purpose::STANDARD
            .encode(sha1(format!("{key}{GUID}").as_bytes()));
        let accepted = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("sec-websocket-accept")
                .then(|| value.trim().to_owned())
        });
        match accepted {
            Some(value) if value == expected => {}
            Some(value) => {
                return Err(format!(
                    "the relay's Sec-WebSocket-Accept is {value}, which is not what the key sent produces"
                ))
            }
            None => return Err("the relay's answer has no Sec-WebSocket-Accept header".to_owned()),
        }

        Ok(Socket {
            stream,
            buffer: buffer[end..].to_vec(),
        })
    }

    /// Read one text frame, answering control pings on the way, waiting at most `idle`.
    pub async fn read(&mut self, idle: Duration) -> Result<Read, String> {
        match tokio::time::timeout(idle, self.read_one()).await {
            Err(_) => Ok(Read::Idle),
            Ok(result) => result,
        }
    }

    /// Ask the relay to prove the path is alive. The relay answers the text `ping` with `pong`.
    pub async fn ping(&mut self) -> Result<(), String> {
        self.write_frame(0x1, b"ping").await
    }

    async fn read_one(&mut self) -> Result<Read, String> {
        loop {
            let (opcode, payload) = self.next_frame().await?;
            match opcode {
                0x1 | 0x2 | 0x0 => {
                    return Ok(Read::Text(String::from_utf8_lossy(&payload).into_owned()))
                }
                0x8 => {
                    let code = if payload.len() >= 2 {
                        u16::from_be_bytes([payload[0], payload[1]])
                    } else {
                        1005
                    };
                    return Err(format!("the relay closed the socket ({code})"));
                }
                0x9 => self.write_frame(0xa, &payload).await?,
                0xa => return Ok(Read::Pong),
                other => return Err(format!("the relay sent frame type {other}")),
            }
        }
    }

    /// One frame: its opcode and its payload, unmasked.
    async fn next_frame(&mut self) -> Result<(u8, Vec<u8>), String> {
        self.fill(2).await?;
        let first = self.buffer[0];
        let second = self.buffer[1];
        let opcode = first & 0x0f;
        let masked = second & 0x80 != 0;
        let mut length = (second & 0x7f) as usize;
        let mut header = 2usize;

        if length == 126 {
            self.fill(4).await?;
            length = u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize;
            header = 4;
        } else if length == 127 {
            self.fill(10).await?;
            let mut eight = [0u8; 8];
            eight.copy_from_slice(&self.buffer[2..10]);
            length = u64::from_be_bytes(eight) as usize;
            header = 10;
        }
        if length > MAX_FRAME {
            return Err(format!("the relay sent a {length} byte frame, which is not a socket message"));
        }
        let mask = if masked {
            self.fill(header + 4).await?;
            let mut mask = [0u8; 4];
            mask.copy_from_slice(&self.buffer[header..header + 4]);
            header += 4;
            Some(mask)
        } else {
            None
        };
        self.fill(header + length).await?;
        let mut payload = self.buffer[header..header + length].to_vec();
        self.buffer.drain(..header + length);
        if let Some(mask) = mask {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        Ok((opcode, payload))
    }

    /// Ensure at least `needed` bytes are buffered.
    async fn fill(&mut self, needed: usize) -> Result<(), String> {
        let mut chunk = [0u8; 4096];
        while self.buffer.len() < needed {
            let read = self
                .stream
                .read(&mut chunk)
                .await
                .map_err(|error| format!("reading from the socket failed: {error}"))?;
            if read == 0 {
                return Err("the relay closed the connection".to_owned());
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
        Ok(())
    }

    /// Write one masked frame, which is what a client is required to send.
    async fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        let length = payload.len();
        if length < 126 {
            frame.push(0x80 | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        let mask: [u8; 4] = rand::random();
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        self.stream
            .write_all(&frame)
            .await
            .map_err(|error| format!("writing to the socket failed: {error}"))?;
        self.stream
            .flush()
            .await
            .map_err(|error| format!("writing to the socket failed: {error}"))
    }
}

/// The TLS configuration: the web's roots, ring, and HTTP/1.1 only.
fn tls_config() -> Result<rustls::ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // ring rather than aws-lc-rs: it is the provider the rest of the app already links through
    // reqwest, so this adds no second crypto stack. rustls marks this constructor deprecated only
    // because a newer provider also offers post-quantum key exchange, which a socket to one relay
    // we control does not need.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
    .with_safe_default_protocol_versions()
    .map_err(|error| format!("this build has no usable TLS versions: {error}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    // An upgrade cannot happen over HTTP/2, so the connection must not offer it.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Split an `https://host[:port]` base URL into the host and the port.
fn split_url(url: &str) -> Result<(String, u16), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("{url} is not an https address"))?;
    let authority = rest.split('/').next().unwrap_or(rest);
    if authority.is_empty() {
        return Err(format!("{url} has no host"));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => Ok((
            host.to_owned(),
            port.parse()
                .map_err(|_| format!("{url} has a port that is not a number"))?,
        )),
        None => Ok((authority.to_owned(), 443)),
    }
}

/// Find `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// SHA-1, which the WebSocket handshake uses for its accept value and nothing else.
///
/// Written out rather than pulled in: this is the only use of SHA-1 in the app, and a dependency
/// for forty lines is not worth its build time or its advisory feed. Tested against the vector in
/// RFC 6455 below.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut message = data.to_vec();
    let bits = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());

    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (index, word) in block.chunks(4).enumerate() {
            w[index] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (index, word) in w.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (index, word) in h.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_the_rfc_6455_handshake_vector() {
        // RFC 6455 section 1.3: this key must produce this accept value, and a real relay will
        // refuse the connection if it does not.
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let accept = base64::engine::general_purpose::STANDARD
            .encode(sha1(format!("{key}{GUID}").as_bytes()));
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn sha1_matches_the_standard_vectors() {
        let hex = |bytes: [u8; 20]| {
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        assert_eq!(hex(sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn a_base_url_splits_into_host_and_port() {
        assert_eq!(
            split_url("https://relay.zajel7.workers.dev").unwrap(),
            ("relay.zajel7.workers.dev".to_owned(), 443)
        );
        assert_eq!(
            split_url("https://127.0.0.1:8787").unwrap(),
            ("127.0.0.1".to_owned(), 8787)
        );
        assert!(split_url("http://relay.example").is_err());
    }
}
