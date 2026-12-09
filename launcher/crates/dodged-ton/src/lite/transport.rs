//! ADNL-TCP client to one liteserver: handshake, AES-256-CTR frames and
//! `adnl.message.query` / `answer`. Returns raw TL answers; trusting them is the
//! verifier's job (`docs/ton-liteserver-proofs.md`, §4). No keys of the wallet,
//! no files: only the server address and its public ed25519 key.

use std::net::SocketAddr;
use std::time::Duration;

use aes::Aes256;
use ctr::cipher::{KeyIvInit, StreamCipher};
use ed25519_dalek::{SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::tl::{put_bytes, put_u32, read_id_bytes, QUERY};

type Aes256Ctr = ctr::Ctr128BE<Aes256>;

/// Largest answer accepted from a server (§4: 8 MiB per answer).
pub const MAX_ANSWER: usize = 8 << 20;
/// TCP connect plus the handshake confirmation.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// One query, until its answer arrives.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(15);

const PUB_ED25519: u32 = 0x4813b4c6;
const MESSAGE_QUERY: u32 = 0xb48bf97a;
const MESSAGE_ANSWER: u32 = 0x0fac8416;

/// A liteserver: address and public key from `global.config.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiteServer {
    pub addr: SocketAddr,
    pub key: [u8; 32],
}

#[derive(Debug)]
pub enum TransportError {
    Timeout,
    Io(std::io::Error),
    /// Bad server key, bad frame checksum, oversized or malformed frame.
    Protocol(&'static str),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Timeout => f.write_str("liteserver timeout"),
            TransportError::Io(e) => write!(f, "liteserver i/o: {e}"),
            TransportError::Protocol(m) => write!(f, "liteserver protocol: {m}"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<std::io::Error> for TransportError {
    fn from(e: std::io::Error) -> Self {
        TransportError::Io(e)
    }
}

/// An open, encrypted ADNL-TCP session. Queries run one at a time.
pub struct Connection {
    stream: TcpStream,
    rx: Aes256Ctr,
    tx: Aes256Ctr,
}

impl Connection {
    pub async fn connect(server: &LiteServer, timeout: Duration) -> Result<Self, TransportError> {
        with_timeout(timeout, async {
            let stream = TcpStream::connect(server.addr).await?;
            Self::handshake(stream, &server.key).await
        })
        .await
    }

    async fn handshake(
        mut stream: TcpStream,
        server_key: &[u8; 32],
    ) -> Result<Self, TransportError> {
        let peer = VerifyingKey::from_bytes(server_key)
            .map_err(|_| TransportError::Protocol("server key is not an ed25519 point"))?;
        let ephemeral = SigningKey::from_bytes(&random());
        let shared = peer
            .to_montgomery()
            .mul_clamped(ephemeral.to_scalar_bytes())
            .to_bytes();

        let mut params = [0u8; 160];
        getrandom::getrandom(&mut params).expect("OS randomness");
        let checksum: [u8; 32] = Sha256::digest(params).into();
        let mut packet = Vec::with_capacity(256);
        packet.extend_from_slice(&key_id(server_key));
        packet.extend_from_slice(ephemeral.verifying_key().as_bytes());
        packet.extend_from_slice(&checksum);
        let mut sealed = params;
        handshake_cipher(&shared, &checksum).apply_keystream(&mut sealed);
        packet.extend_from_slice(&sealed);
        stream.write_all(&packet).await?;

        let (rx, tx) = session_ciphers(&params, false);
        let mut conn = Self { stream, rx, tx };
        // The server confirms the session with one empty frame.
        if !conn.read_frame().await?.is_empty() {
            return Err(TransportError::Protocol(
                "handshake confirmation is not empty",
            ));
        }
        Ok(conn)
    }

    /// Sends one boxed lite_api request (see `tl::LiteRequest::to_bytes`) and
    /// returns the raw TL answer, which may be `liteServer.error`.
    pub async fn query(
        &mut self,
        request: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, TransportError> {
        let query_id = random();
        let mut lite = Vec::with_capacity(request.len() + 8);
        put_u32(&mut lite, QUERY);
        put_bytes(&mut lite, request);
        let mut msg = Vec::with_capacity(lite.len() + 40);
        put_u32(&mut msg, MESSAGE_QUERY);
        msg.extend_from_slice(&query_id);
        put_bytes(&mut msg, &lite);
        with_timeout(timeout, async {
            self.write_frame(&msg).await?;
            loop {
                let frame = self.read_frame().await?;
                if frame.len() < 4 || frame[..4] != MESSAGE_ANSWER.to_le_bytes() {
                    continue; // other ADNL messages (e.g. pong) are not ours
                }
                let (id, answer) = read_id_bytes(&frame[4..])
                    .map_err(|_| TransportError::Protocol("malformed adnl.message.answer"))?;
                if id == query_id {
                    return Ok(answer.to_vec());
                }
            }
        })
        .await
    }

    async fn write_frame(&mut self, data: &[u8]) -> Result<(), TransportError> {
        let mut buf = seal(&random(), data);
        self.tx.apply_keystream(&mut buf);
        self.stream.write_all(&buf).await?;
        Ok(())
    }

    async fn read_frame(&mut self) -> Result<Vec<u8>, TransportError> {
        let mut len = [0u8; 4];
        self.stream.read_exact(&mut len).await?;
        self.rx.apply_keystream(&mut len);
        let len = u32::from_le_bytes(len) as usize;
        if !(64..=MAX_ANSWER + 128).contains(&len) {
            return Err(TransportError::Protocol("frame length out of range"));
        }
        let mut body = vec![0u8; len];
        self.stream.read_exact(&mut body).await?;
        self.rx.apply_keystream(&mut body);
        let (payload, hash) = body.split_at(len - 32);
        if Sha256::digest(payload).as_slice() != hash {
            return Err(TransportError::Protocol("frame checksum mismatch"));
        }
        Ok(payload[32..].to_vec())
    }
}

async fn with_timeout<T>(
    timeout: Duration,
    fut: impl std::future::Future<Output = Result<T, TransportError>>,
) -> Result<T, TransportError> {
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| TransportError::Timeout)?
}

fn random() -> [u8; 32] {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("OS randomness");
    b
}

/// ADNL short id of an ed25519 key: sha256 of boxed `pub.ed25519`.
fn key_id(key: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(PUB_ED25519.to_le_bytes());
    h.update(key);
    h.finalize().into()
}

fn handshake_cipher(shared: &[u8; 32], checksum: &[u8; 32]) -> Aes256Ctr {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&shared[..16]);
    key[16..].copy_from_slice(&checksum[16..]);
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&checksum[..4]);
    iv[4..].copy_from_slice(&shared[20..]);
    Aes256Ctr::new(&key.into(), &iv.into())
}

/// `(rx, tx)` from the 160 session bytes; the server side is mirrored.
fn session_ciphers(params: &[u8; 160], server: bool) -> (Aes256Ctr, Aes256Ctr) {
    let a = Aes256Ctr::new(params[..32].into(), params[64..80].into());
    let b = Aes256Ctr::new(params[32..64].into(), params[80..96].into());
    if server {
        (b, a)
    } else {
        (a, b)
    }
}

/// Plain frame: `len | nonce | data | sha256(nonce | data)`.
fn seal(nonce: &[u8; 32], data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(data.len() + 68);
    buf.extend_from_slice(&((data.len() + 64) as u32).to_le_bytes());
    buf.extend_from_slice(nonce);
    buf.extend_from_slice(data);
    let hash = Sha256::digest(&buf[4..]);
    buf.extend_from_slice(&hash);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// Minimal loopback liteserver side of the handshake, for transport tests.
    async fn accept(
        listener: &TcpListener,
        secret: &SigningKey,
    ) -> (TcpStream, Aes256Ctr, Aes256Ctr) {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut packet = [0u8; 256];
        s.read_exact(&mut packet).await.unwrap();
        assert_eq!(packet[..32], key_id(secret.verifying_key().as_bytes()));
        let client = VerifyingKey::from_bytes(packet[32..64].try_into().unwrap()).unwrap();
        let shared = client
            .to_montgomery()
            .mul_clamped(secret.to_scalar_bytes())
            .to_bytes();
        let checksum: [u8; 32] = packet[64..96].try_into().unwrap();
        let mut params: [u8; 160] = packet[96..].try_into().unwrap();
        handshake_cipher(&shared, &checksum).apply_keystream(&mut params);
        assert_eq!(Sha256::digest(params).as_slice(), checksum);
        let (rx, tx) = session_ciphers(&params, true);
        (s, rx, tx)
    }

    async fn send(s: &mut TcpStream, tx: &mut Aes256Ctr, data: &[u8]) {
        let mut buf = seal(&[7; 32], data);
        tx.apply_keystream(&mut buf);
        s.write_all(&buf).await.unwrap();
    }

    async fn recv(s: &mut TcpStream, rx: &mut Aes256Ctr) -> Vec<u8> {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).await.unwrap();
        rx.apply_keystream(&mut len);
        let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut body).await.unwrap();
        rx.apply_keystream(&mut body);
        body[32..body.len() - 32].to_vec()
    }

    async fn server() -> (TcpListener, SigningKey, LiteServer) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let secret = SigningKey::from_bytes(&[42; 32]);
        let server = LiteServer {
            addr: listener.local_addr().unwrap(),
            key: secret.verifying_key().to_bytes(),
        };
        (listener, secret, server)
    }

    #[tokio::test]
    async fn query_round_trip_over_loopback() {
        let (listener, secret, server) = server().await;
        let srv = tokio::spawn(async move {
            let (mut s, mut rx, mut tx) = accept(&listener, &secret).await;
            send(&mut s, &mut tx, &[]).await;
            let msg = recv(&mut s, &mut rx).await;
            assert_eq!(msg[..4], MESSAGE_QUERY.to_le_bytes());
            let (id, lite) = read_id_bytes(&msg[4..]).unwrap();
            assert_eq!(lite[..4], QUERY.to_le_bytes());
            let mut answer = MESSAGE_ANSWER.to_le_bytes().to_vec();
            answer.extend_from_slice(&[0; 32]); // a stale id first: must be skipped
            put_bytes(&mut answer, b"stale");
            send(&mut s, &mut tx, &answer).await;
            let mut answer = MESSAGE_ANSWER.to_le_bytes().to_vec();
            answer.extend_from_slice(&id);
            put_bytes(&mut answer, b"pong-bytes");
            send(&mut s, &mut tx, &answer).await;
        });
        let mut conn = Connection::connect(&server, CONNECT_TIMEOUT).await.unwrap();
        let answer = conn
            .query(b"\x2e\xe6\xb5\x89", QUERY_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(answer, b"pong-bytes");
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn silent_server_times_out() {
        let (listener, _secret, server) = server().await;
        let _hold = tokio::spawn(async move {
            let (_s, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let err = Connection::connect(&server, Duration::from_millis(200))
            .await
            .err()
            .unwrap();
        assert!(matches!(err, TransportError::Timeout), "{err}");
    }

    #[tokio::test]
    async fn closed_connection_and_refused_port_are_io_errors() {
        let (listener, _secret, server) = server().await;
        let closer = tokio::spawn(async move {
            drop(listener.accept().await.unwrap());
        });
        let err = Connection::connect(&server, CONNECT_TIMEOUT)
            .await
            .err()
            .unwrap();
        assert!(matches!(err, TransportError::Io(_)), "{err}");
        closer.await.unwrap();
        // The listener is gone now: the port refuses.
        let err = Connection::connect(&server, CONNECT_TIMEOUT)
            .await
            .err()
            .unwrap();
        assert!(matches!(err, TransportError::Io(_)), "{err}");
    }

    #[tokio::test]
    async fn corrupted_and_oversized_frames_are_rejected() {
        for oversized in [false, true] {
            let (listener, secret, server) = server().await;
            let srv = tokio::spawn(async move {
                let (mut s, _rx, mut tx) = accept(&listener, &secret).await;
                let mut buf = seal(&[7; 32], &[]);
                if oversized {
                    buf[..4].copy_from_slice(&((MAX_ANSWER + 1024) as u32).to_le_bytes());
                } else {
                    buf[40] ^= 1; // flip a checksum bit
                }
                tx.apply_keystream(&mut buf);
                s.write_all(&buf).await.unwrap();
                tokio::time::sleep(Duration::from_millis(200)).await;
            });
            let err = Connection::connect(&server, CONNECT_TIMEOUT)
                .await
                .err()
                .unwrap();
            assert!(matches!(err, TransportError::Protocol(_)), "{err}");
            srv.await.unwrap();
        }
    }
}
