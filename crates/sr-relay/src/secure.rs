use std::time::Duration;

use bytes::BytesMut;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf::{KeyType, Salt, HKDF_SHA256};
use ring::rand::SystemRandom;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::bytes_codec::{decode_frame, encode_frame, FrameError};

const PROTOCOL_VERSION: u8 = 1;
const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
const INIT_HELLO_LEN: usize = 1 + 32 + 32 + 32; // version + ed25519_pub + x25519_pub + nonce
const RESP_BODY_LEN: usize = 1 + 32 + 32 + 32;
const RESP_REPLY_LEN: usize = RESP_BODY_LEN + 64;
const AUTH_CONFIRM_LEN: usize = 64;

const INFO_I2R: &[u8] = b"lf-e2e-v1-i2r";
const INFO_R2I: &[u8] = b"lf-e2e-v1-r2i";
const DIR_I2R: u8 = 1;
const DIR_R2I: u8 = 2;

#[derive(Debug, Error)]
pub enum SecureError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame error: {0}")]
    Frame(#[from] FrameError),
    #[error("handshake timeout")]
    Timeout,
    #[error("unexpected eof")]
    Eof,
    #[error("protocol version mismatch: {0}")]
    VersionMismatch(u8),
    #[error("invalid handshake message length")]
    InvalidHandshakeLen,
    #[error("invalid peer public key")]
    InvalidPeerKey,
    #[error("peer signature verification failed")]
    BadSignature,
    #[error("peer fingerprint mismatch (expected pinned identity)")]
    FingerprintMismatch,
    #[error("crypto operation failed")]
    Crypto,
    #[error("sequence counter exhausted")]
    SequenceExhausted,
    #[error("aead decryption failed")]
    DecryptFailed,
}

struct KeyBytesLen;

impl KeyType for KeyBytesLen {
    fn len(&self) -> usize {
        32
    }
}

pub fn ed25519_fingerprint(vk: &VerifyingKey) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(vk.as_bytes());
    hasher.finalize().into()
}

pub fn ed25519_fingerprint_hex(vk: &VerifyingKey) -> String {
    hex::encode(ed25519_fingerprint(vk))
}

#[derive(Clone, Debug)]
pub struct PeerIdentity {
    pub public_key: [u8; 32],
    pub fingerprint: [u8; 32],
}

impl PeerIdentity {
    pub fn fingerprint_hex(&self) -> String {
        hex::encode(self.fingerprint)
    }
}

const RECV_SCRATCH_BYTES: usize = 65_536;
const RETAINED_BUF_CAP_LIMIT: usize = 2 * 1024 * 1024;
const RETAINED_BUF_SHRINK_TARGET: usize = 256 * 1024;

pub struct SecureChannel<S> {
    stream: S,
    read_buf: BytesMut,
    recv_scratch: Vec<u8>,
    seal_buf: Vec<u8>,
    send_wire: BytesMut,
    send_key: LessSafeKey,
    recv_key: LessSafeKey,
    send_dir: u8,
    recv_dir: u8,
    send_seq: u64,
    recv_seq: u64,
    pub peer: PeerIdentity,
}

fn make_nonce(seq: u64) -> Nonce {
    let mut raw = [0u8; 12];
    raw[4..12].copy_from_slice(&seq.to_be_bytes());
    Nonce::assume_unique_for_key(raw)
}

fn make_aad(dir: u8, seq: u64) -> [u8; 18] {
    let mut aad = [0u8; 18];
    aad[..9].copy_from_slice(b"lf-rec-v1");
    aad[9] = dir;
    aad[10..18].copy_from_slice(&seq.to_be_bytes());
    aad
}

fn derive_directional_keys(
    shared: &[u8],
    transcript_hash: &[u8; 32],
) -> Result<(LessSafeKey, LessSafeKey), SecureError> {
    let salt = Salt::new(HKDF_SHA256, transcript_hash);
    let prk = salt.extract(shared);

    let mut i2r = [0u8; 32];
    prk.expand(&[INFO_I2R], KeyBytesLen)
        .map_err(|_| SecureError::Crypto)?
        .fill(&mut i2r)
        .map_err(|_| SecureError::Crypto)?;

    let mut r2i = [0u8; 32];
    prk.expand(&[INFO_R2I], KeyBytesLen)
        .map_err(|_| SecureError::Crypto)?
        .fill(&mut r2i)
        .map_err(|_| SecureError::Crypto)?;

    let k_i2r = LessSafeKey::new(
        UnboundKey::new(&CHACHA20_POLY1305, &i2r).map_err(|_| SecureError::Crypto)?,
    );
    let k_r2i = LessSafeKey::new(
        UnboundKey::new(&CHACHA20_POLY1305, &r2i).map_err(|_| SecureError::Crypto)?,
    );
    Ok((k_i2r, k_r2i))
}

async fn write_framed_with_buf<S: AsyncWrite + Unpin>(
    stream: &mut S,
    payload: &[u8],
    wire_buf: &mut BytesMut,
) -> Result<(), SecureError> {
    wire_buf.clear();
    encode_frame(payload, wire_buf)?;
    stream.write_all(wire_buf).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_framed_with_scratch<S: AsyncRead + Unpin>(
    stream: &mut S,
    read_buf: &mut BytesMut,
    scratch: &mut [u8],
    max_len: usize,
    wait: Duration,
) -> Result<Vec<u8>, SecureError> {
    timeout(wait, async {
        loop {
            if let Some(frame) = decode_frame(read_buf, max_len)? {
                return Ok(frame);
            }
            let n = stream.read(scratch).await?;
            if n == 0 {
                return Err(SecureError::Eof);
            }
            read_buf.extend_from_slice(&scratch[..n]);
        }
    })
    .await
    .map_err(|_| SecureError::Timeout)?
}

fn transcript_digest(init_hello: &[u8], resp_body: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"starrift-e2e-v1");
    hasher.update(init_hello);
    hasher.update(resp_body);
    hasher.finalize().into()
}

fn confirm_message(transcript: &[u8; 32]) -> [u8; 40] {
    let mut msg = [0u8; 40];
    msg[..8].copy_from_slice(b"lf-auth!");
    msg[8..40].copy_from_slice(transcript);
    msg
}

pub async fn handshake_initiator<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    local_id: &SigningKey,
    expected_peer_fp: Option<&[u8; 32]>,
    wait: Duration,
) -> Result<SecureChannel<S>, SecureError> {
    let rng = SystemRandom::new();
    let eph_priv = EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| SecureError::Crypto)?;
    let eph_pub = eph_priv
        .compute_public_key()
        .map_err(|_| SecureError::Crypto)?;
    let mut nonce = [0u8; 32];
    rand::RngCore::fill_bytes(&mut OsRng, &mut nonce);

    let mut init_hello = Vec::with_capacity(INIT_HELLO_LEN);
    init_hello.push(PROTOCOL_VERSION);
    init_hello.extend_from_slice(local_id.verifying_key().as_bytes());
    init_hello.extend_from_slice(eph_pub.as_ref());
    init_hello.extend_from_slice(&nonce);

    let mut read_buf = BytesMut::with_capacity(RECV_SCRATCH_BYTES);
    let mut recv_scratch = vec![0u8; RECV_SCRATCH_BYTES];
    let mut send_wire = BytesMut::with_capacity(4096);
    write_framed_with_buf(&mut stream, &init_hello, &mut send_wire).await?;

    let reply = read_framed_with_scratch(
        &mut stream,
        &mut read_buf,
        &mut recv_scratch,
        RESP_REPLY_LEN,
        wait,
    )
    .await?;
    if reply.len() != RESP_REPLY_LEN {
        return Err(SecureError::InvalidHandshakeLen);
    }
    let resp_body = &reply[..RESP_BODY_LEN];
    if resp_body[0] != PROTOCOL_VERSION {
        return Err(SecureError::VersionMismatch(resp_body[0]));
    }
    let resp_ed_bytes: [u8; 32] = resp_body[1..33]
        .try_into()
        .map_err(|_| SecureError::InvalidHandshakeLen)?;
    let resp_x_bytes: [u8; 32] = resp_body[33..65]
        .try_into()
        .map_err(|_| SecureError::InvalidHandshakeLen)?;
    let resp_sig_bytes: [u8; 64] = reply[RESP_BODY_LEN..RESP_REPLY_LEN]
        .try_into()
        .map_err(|_| SecureError::InvalidHandshakeLen)?;

    let peer_vk =
        VerifyingKey::from_bytes(&resp_ed_bytes).map_err(|_| SecureError::InvalidPeerKey)?;
    let peer_fp = ed25519_fingerprint(&peer_vk);
    if let Some(expected) = expected_peer_fp {
        if &peer_fp != expected {
            return Err(SecureError::FingerprintMismatch);
        }
    }

    let transcript = transcript_digest(&init_hello, resp_body);
    let sig = Signature::from_bytes(&resp_sig_bytes);
    peer_vk
        .verify(&transcript, &sig)
        .map_err(|_| SecureError::BadSignature)?;

    let confirm_sig = local_id.sign(&confirm_message(&transcript));
    write_framed_with_buf(&mut stream, &confirm_sig.to_bytes(), &mut send_wire).await?;

    let peer_x = UnparsedPublicKey::new(&X25519, resp_x_bytes);
    let (k_i2r, k_r2i) = agree_ephemeral(eph_priv, &peer_x, |shared| {
        derive_directional_keys(shared, &transcript)
    })
    .map_err(|_| SecureError::Crypto)??;

    Ok(SecureChannel {
        stream,
        read_buf,
        recv_scratch,
        seal_buf: Vec::with_capacity(4096),
        send_wire,
        send_key: k_i2r,
        recv_key: k_r2i,
        send_dir: DIR_I2R,
        recv_dir: DIR_R2I,
        send_seq: 0,
        recv_seq: 0,
        peer: PeerIdentity {
            public_key: resp_ed_bytes,
            fingerprint: peer_fp,
        },
    })
}

pub async fn handshake_responder<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    local_id: &SigningKey,
    expected_peer_fp: Option<&[u8; 32]>,
    wait: Duration,
) -> Result<SecureChannel<S>, SecureError> {
    let mut read_buf = BytesMut::with_capacity(RECV_SCRATCH_BYTES);
    let mut recv_scratch = vec![0u8; RECV_SCRATCH_BYTES];
    let mut send_wire = BytesMut::with_capacity(4096);
    let init_hello = read_framed_with_scratch(
        &mut stream,
        &mut read_buf,
        &mut recv_scratch,
        INIT_HELLO_LEN,
        wait,
    )
    .await?;
    if init_hello.len() != INIT_HELLO_LEN {
        return Err(SecureError::InvalidHandshakeLen);
    }
    if init_hello[0] != PROTOCOL_VERSION {
        return Err(SecureError::VersionMismatch(init_hello[0]));
    }
    let init_ed_bytes: [u8; 32] = init_hello[1..33]
        .try_into()
        .map_err(|_| SecureError::InvalidHandshakeLen)?;
    let init_x_bytes: [u8; 32] = init_hello[33..65]
        .try_into()
        .map_err(|_| SecureError::InvalidHandshakeLen)?;

    let peer_vk =
        VerifyingKey::from_bytes(&init_ed_bytes).map_err(|_| SecureError::InvalidPeerKey)?;
    let peer_fp = ed25519_fingerprint(&peer_vk);
    if let Some(expected) = expected_peer_fp {
        if &peer_fp != expected {
            return Err(SecureError::FingerprintMismatch);
        }
    }

    let rng = SystemRandom::new();
    let eph_priv = EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| SecureError::Crypto)?;
    let eph_pub = eph_priv
        .compute_public_key()
        .map_err(|_| SecureError::Crypto)?;
    let mut nonce = [0u8; 32];
    rand::RngCore::fill_bytes(&mut OsRng, &mut nonce);

    let mut resp_body = Vec::with_capacity(RESP_BODY_LEN);
    resp_body.push(PROTOCOL_VERSION);
    resp_body.extend_from_slice(local_id.verifying_key().as_bytes());
    resp_body.extend_from_slice(eph_pub.as_ref());
    resp_body.extend_from_slice(&nonce);

    let transcript = transcript_digest(&init_hello, &resp_body);
    let sig = local_id.sign(&transcript);

    let mut reply = Vec::with_capacity(RESP_REPLY_LEN);
    reply.extend_from_slice(&resp_body);
    reply.extend_from_slice(&sig.to_bytes());
    write_framed_with_buf(&mut stream, &reply, &mut send_wire).await?;

    let confirm = read_framed_with_scratch(
        &mut stream,
        &mut read_buf,
        &mut recv_scratch,
        AUTH_CONFIRM_LEN,
        wait,
    )
    .await?;
    if confirm.len() != AUTH_CONFIRM_LEN {
        return Err(SecureError::InvalidHandshakeLen);
    }
    let confirm_sig_bytes: [u8; 64] = confirm
        .as_slice()
        .try_into()
        .map_err(|_| SecureError::InvalidHandshakeLen)?;
    let confirm_sig = Signature::from_bytes(&confirm_sig_bytes);
    peer_vk
        .verify(&confirm_message(&transcript), &confirm_sig)
        .map_err(|_| SecureError::BadSignature)?;

    let peer_x = UnparsedPublicKey::new(&X25519, init_x_bytes);
    let (k_i2r, k_r2i) = agree_ephemeral(eph_priv, &peer_x, |shared| {
        derive_directional_keys(shared, &transcript)
    })
    .map_err(|_| SecureError::Crypto)??;

    Ok(SecureChannel {
        stream,
        read_buf,
        recv_scratch,
        seal_buf: Vec::with_capacity(4096),
        send_wire,
        send_key: k_r2i,
        recv_key: k_i2r,
        send_dir: DIR_R2I,
        recv_dir: DIR_I2R,
        send_seq: 0,
        recv_seq: 0,
        peer: PeerIdentity {
            public_key: init_ed_bytes,
            fingerprint: peer_fp,
        },
    })
}

impl<S: AsyncRead + AsyncWrite + Unpin> SecureChannel<S> {
    pub async fn send(&mut self, plaintext: &[u8]) -> Result<(), SecureError> {
        let seq = self.send_seq;
        self.send_seq = self
            .send_seq
            .checked_add(1)
            .ok_or(SecureError::SequenceExhausted)?;
        self.seal_buf.clear();
        self.seal_buf.reserve(plaintext.len() + 16);
        self.seal_buf.extend_from_slice(plaintext);
        let aad = make_aad(self.send_dir, seq);
        self.send_key
            .seal_in_place_append_tag(make_nonce(seq), Aad::from(aad), &mut self.seal_buf)
            .map_err(|_| SecureError::Crypto)?;
        write_framed_with_buf(&mut self.stream, &self.seal_buf, &mut self.send_wire).await?;
        if self.seal_buf.capacity() > RETAINED_BUF_CAP_LIMIT {
            self.seal_buf.clear();
            self.seal_buf.shrink_to(RETAINED_BUF_SHRINK_TARGET);
        }
        if self.send_wire.capacity() > RETAINED_BUF_CAP_LIMIT {
            self.send_wire = BytesMut::with_capacity(RETAINED_BUF_SHRINK_TARGET);
        }
        Ok(())
    }

    /// Encrypts and sends a batch of records with a single TCP write/flush per ~256 KB chunk.
    /// Wire-identical to calling `send()` for each record individually.
    pub async fn send_batch(&mut self, plaintexts: &[Vec<u8>]) -> Result<(), SecureError> {
        const FLUSH_THRESHOLD: usize = 256 * 1024;
        self.send_wire.clear();
        for pt in plaintexts {
            let seq = self.send_seq;
            self.send_seq = self
                .send_seq
                .checked_add(1)
                .ok_or(SecureError::SequenceExhausted)?;
            self.seal_buf.clear();
            self.seal_buf.reserve(pt.len() + 16);
            self.seal_buf.extend_from_slice(pt);
            let aad = make_aad(self.send_dir, seq);
            self.send_key
                .seal_in_place_append_tag(make_nonce(seq), Aad::from(aad), &mut self.seal_buf)
                .map_err(|_| SecureError::Crypto)?;
            encode_frame(&self.seal_buf, &mut self.send_wire)?;
            if self.send_wire.len() >= FLUSH_THRESHOLD {
                self.stream.write_all(&self.send_wire).await?;
                self.send_wire.clear();
            }
        }
        if !self.send_wire.is_empty() {
            self.stream.write_all(&self.send_wire).await?;
            self.send_wire.clear();
        }
        self.stream.flush().await?;
        if self.seal_buf.capacity() > RETAINED_BUF_CAP_LIMIT {
            self.seal_buf.clear();
            self.seal_buf.shrink_to(RETAINED_BUF_SHRINK_TARGET);
        }
        if self.send_wire.capacity() > RETAINED_BUF_CAP_LIMIT {
            self.send_wire = BytesMut::with_capacity(RETAINED_BUF_SHRINK_TARGET);
        }
        Ok(())
    }

    pub async fn recv(&mut self, wait: Duration) -> Result<Vec<u8>, SecureError> {
        let mut ciphertext = read_framed_with_scratch(
            &mut self.stream,
            &mut self.read_buf,
            &mut self.recv_scratch,
            MAX_RECORD_BYTES,
            wait,
        )
        .await?;
        let seq = self.recv_seq;
        self.recv_seq = self
            .recv_seq
            .checked_add(1)
            .ok_or(SecureError::SequenceExhausted)?;
        let aad = make_aad(self.recv_dir, seq);
        let plain_len = self
            .recv_key
            .open_in_place(make_nonce(seq), Aad::from(aad), &mut ciphertext)
            .map_err(|_| SecureError::DecryptFailed)?
            .len();
        ciphertext.truncate(plain_len);
        Ok(ciphertext)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mutual_handshake_and_bidirectional_encrypted_records() {
        let init_key = SigningKey::generate(&mut OsRng);
        let resp_key = SigningKey::generate(&mut OsRng);
        let init_fp = ed25519_fingerprint(&init_key.verifying_key());
        let resp_fp = ed25519_fingerprint(&resp_key.verifying_key());
        let (a, b) = tokio::io::duplex(65_536);

        let init_fut = handshake_initiator(a, &init_key, Some(&resp_fp), Duration::from_secs(2));
        let resp_fut = handshake_responder(b, &resp_key, Some(&init_fp), Duration::from_secs(2));
        let (mut ch_i, mut ch_r) = tokio::try_join!(init_fut, resp_fut).unwrap();

        assert_eq!(ch_i.peer.fingerprint, resp_fp);
        assert_eq!(ch_r.peer.fingerprint, init_fp);

        ch_i.send(b"hello host").await.unwrap();
        assert_eq!(ch_r.recv(Duration::from_secs(2)).await.unwrap(), b"hello host");

        ch_r.send(b"hello controller").await.unwrap();
        assert_eq!(
            ch_i.recv(Duration::from_secs(2)).await.unwrap(),
            b"hello controller"
        );
    }

    #[tokio::test]
    async fn wrong_pinned_fingerprint_fails_closed() {
        let init_key = SigningKey::generate(&mut OsRng);
        let resp_key = SigningKey::generate(&mut OsRng);
        let wrong_fp = [0x42u8; 32];
        let (a, b) = tokio::io::duplex(65_536);

        let init_fut = handshake_initiator(a, &init_key, Some(&wrong_fp), Duration::from_secs(2));
        let resp_fut = handshake_responder(b, &resp_key, None, Duration::from_secs(2));
        let (res_i, _res_r) = tokio::join!(init_fut, resp_fut);
        assert!(matches!(res_i, Err(SecureError::FingerprintMismatch)));
    }

    #[tokio::test]
    async fn recv_is_cancel_safe_across_select_ticks() {
        let init_key = SigningKey::generate(&mut OsRng);
        let resp_key = SigningKey::generate(&mut OsRng);
        let (a, b) = tokio::io::duplex(65_536);
        let (mut ch_i, mut ch_r) = tokio::try_join!(
            handshake_initiator(a, &init_key, None, Duration::from_secs(2)),
            handshake_responder(b, &resp_key, None, Duration::from_secs(2))
        )
        .unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
        let sender = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            ch_i.send(b"after-ticks").await.unwrap();
        });
        let _ = tx;

        let mut tick = tokio::time::interval(Duration::from_millis(10));
        let mut ticks = 0u32;
        let received = loop {
            tokio::select! {
                _ = tick.tick() => { ticks += 1; }
                _ = rx.recv() => {}
                res = ch_r.recv(Duration::from_secs(2)) => break res.unwrap(),
            }
        };
        sender.await.unwrap();
        assert!(ticks >= 2);
        assert_eq!(received, b"after-ticks");
    }
}
