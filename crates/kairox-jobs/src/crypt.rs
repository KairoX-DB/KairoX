//! Passphrase encryption of job files, streamed in chunks.
//!
//! Exports can be encrypted so the files are safe on a share or in a
//! bucket; imports recognise such files and decrypt them with the same
//! passphrase. Nothing is held in memory beyond one chunk.
//!
//! File layout (`.kxenc`):
//!
//! | bytes | what                                                        |
//! |-------|-------------------------------------------------------------|
//! | 8     | `KXENC1\n\0`                                                |
//! | 16    | Argon2id salt                                               |
//! | 7     | nonce prefix (random)                                       |
//! | 16    | key check: the AES-GCM tag of an empty message              |
//! | ...   | chunks of AES-256-GCM ciphertext, each with its 16-byte tag |
//!
//! The key is Argon2id(passphrase, salt), as for configuration backups.
//! Chunk `i` uses the nonce `prefix ‖ i (u32, big endian) ‖ last` and the
//! header as associated data (the STREAM construction). Every chunk but the
//! last holds exactly [`CHUNK`] bytes of plaintext and the last holds fewer
//! (possibly none) with `last = 1`, so a file cut short, reordered or
//! extended fails to decrypt. The key check (nonce `prefix ‖ FFFFFFFF ‖ 2`)
//! tells a wrong passphrase apart from a damaged file.

use crate::random_bytes;
use aes_gcm::aead::{AeadInOut, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use argon2::Argon2;
use kairox_core::{Error, Result};
use std::io::{self, Read, Write};

pub const MAGIC: &[u8; 8] = b"KXENC1\n\0";
/// File name suffix of encrypted files.
pub const SUFFIX: &str = ".kxenc";
/// Plaintext bytes per chunk.
pub const CHUNK: usize = 64 * 1024;
const SALT: usize = 16;
const PREFIX: usize = 7;
const TAG: usize = 16;
pub const HEADER: usize = MAGIC.len() + SALT + PREFIX + TAG;

/// Why a file could not be opened.
pub const WRONG_PASSPHRASE: &str = "wrong passphrase for this encrypted file";
pub const DAMAGED: &str = "the encrypted file is damaged or cut short";

/// Argon2id key from a passphrase (off the async threads: it is slow on purpose).
pub(crate) async fn derive(pass: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let (pass, salt) = (pass.to_string(), salt.to_vec());
    tokio::task::spawn_blocking(move || {
        let mut key = [0u8; 32];
        Argon2::default()
            .hash_password_into(pass.as_bytes(), &salt, &mut key)
            .map_err(|e| Error::Storage(format!("key derivation: {e}")))?;
        Ok(key)
    })
    .await
    .map_err(|e| Error::Storage(e.to_string()))?
}

/// True when `head` (the first bytes of a file) starts an encrypted file.
pub fn is_encrypted(head: &[u8]) -> bool {
    head.starts_with(MAGIC)
}

/// A key and the header that goes with it.
#[derive(Clone)]
pub struct Key {
    cipher: Aes256Gcm,
    header: [u8; HEADER],
}

impl Key {
    fn nonce(&self, counter: u32, flag: u8) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[..PREFIX].copy_from_slice(&self.header[MAGIC.len() + SALT..MAGIC.len() + SALT + PREFIX]);
        n[PREFIX..PREFIX + 4].copy_from_slice(&counter.to_be_bytes());
        n[11] = flag;
        n
    }

    fn check_tag(&self) -> Tag {
        let mut empty = [0u8; 0];
        self.cipher
            .encrypt_inout_detached(&Nonce::from(self.nonce(u32::MAX, 2)), &[], (&mut empty[..]).into())
            .expect("empty message encrypts")
    }

    /// A new key for writing: fresh salt and nonce prefix.
    pub async fn new(pass: &str) -> Result<Key> {
        let salt = random_bytes::<SALT>();
        let prefix = random_bytes::<PREFIX>();
        let k = derive(pass, &salt).await?;
        let mut header = [0u8; HEADER];
        header[..MAGIC.len()].copy_from_slice(MAGIC);
        header[MAGIC.len()..MAGIC.len() + SALT].copy_from_slice(&salt);
        header[MAGIC.len() + SALT..MAGIC.len() + SALT + PREFIX].copy_from_slice(&prefix);
        let mut key = Key { cipher: Aes256Gcm::new(&k.into()), header };
        let tag = key.check_tag();
        key.header[HEADER - TAG..].copy_from_slice(&tag);
        Ok(key)
    }

    /// The same key with a fresh nonce prefix, for another file: no
    /// second Argon2 run, and no nonce is ever used twice.
    pub fn sibling(&self) -> Key {
        let mut key = self.clone();
        key.header[MAGIC.len() + SALT..MAGIC.len() + SALT + PREFIX].copy_from_slice(&random_bytes::<PREFIX>());
        let tag = key.check_tag();
        key.header[HEADER - TAG..].copy_from_slice(&tag);
        key
    }

    /// The key of an existing file, from its header. `Err` with
    /// [`WRONG_PASSPHRASE`] when the passphrase does not match.
    pub async fn open(header: &[u8; HEADER], pass: &str) -> std::result::Result<Key, String> {
        if !is_encrypted(header) {
            return Err("not an encrypted KairoX file".into());
        }
        let salt = &header[MAGIC.len()..MAGIC.len() + SALT];
        let k = derive(pass, salt).await.map_err(|e| e.to_string())?;
        let key = Key { cipher: Aes256Gcm::new(&k.into()), header: *header };
        let want = &header[HEADER - TAG..];
        // Constant time is not needed: the tag is public in the file.
        if key.check_tag().as_slice() != want {
            return Err(WRONG_PASSPHRASE.into());
        }
        Ok(key)
    }
}

/// Read the header of an encrypted file; `None` when the file is not encrypted.
pub fn read_header(r: &mut impl Read) -> io::Result<Option<[u8; HEADER]>> {
    let mut h = [0u8; HEADER];
    let n = read_full(r, &mut h)?;
    if n < HEADER || !is_encrypted(&h) {
        return Ok(None);
    }
    Ok(Some(h))
}

/// Read until `buf` is full or the reader ends; the bytes read.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Encrypts everything written to it; call [`EncryptWriter::finish`] at the end.
pub struct EncryptWriter<W: Write> {
    inner: W,
    key: Key,
    buf: Vec<u8>,
    counter: u32,
}

impl<W: Write> EncryptWriter<W> {
    /// Writes the header straight away.
    pub fn new(mut inner: W, key: Key) -> io::Result<Self> {
        inner.write_all(&key.header)?;
        Ok(EncryptWriter { inner, key, buf: Vec::with_capacity(CHUNK + TAG), counter: 0 })
    }

    fn seal(&mut self, last: bool) -> io::Result<()> {
        let nonce = self.key.nonce(self.counter, last as u8);
        self.key
            .cipher
            .encrypt_in_place(&Nonce::from(nonce), &self.key.header, &mut self.buf)
            .map_err(|_| io::Error::other("encryption failed"))?;
        self.inner.write_all(&self.buf)?;
        self.buf.clear();
        self.counter =
            self.counter.checked_add(1).ok_or_else(|| io::Error::other("file too large to encrypt (over 256 TiB)"))?;
        Ok(())
    }

    /// Write the last chunk and hand back the inner writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.seal(true)?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for EncryptWriter<W> {
    fn write(&mut self, mut b: &[u8]) -> io::Result<usize> {
        let n = b.len();
        while !b.is_empty() {
            let take = (CHUNK - self.buf.len()).min(b.len());
            self.buf.extend_from_slice(&b[..take]);
            b = &b[take..];
            if self.buf.len() == CHUNK {
                self.seal(false)?;
            }
        }
        Ok(n)
    }

    /// Flushes the inner writer; a partial chunk stays buffered.
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Decrypts a file whose header was already read with [`read_header`].
pub struct DecryptReader<R: Read> {
    inner: R,
    key: Key,
    buf: Vec<u8>,
    pos: usize,
    counter: u32,
    done: bool,
}

impl<R: Read> DecryptReader<R> {
    pub fn new(inner: R, key: Key) -> Self {
        DecryptReader { inner, key, buf: Vec::with_capacity(CHUNK + TAG), pos: 0, counter: 0, done: false }
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, DAMAGED);
        self.buf.resize(CHUNK + TAG, 0);
        let n = read_full(&mut self.inner, &mut self.buf)?;
        self.buf.truncate(n);
        self.pos = 0;
        let last = n < CHUNK + TAG;
        if n < TAG {
            return Err(damaged());
        }
        let nonce = self.key.nonce(self.counter, last as u8);
        self.key
            .cipher
            .decrypt_in_place(&Nonce::from(nonce), &self.key.header, &mut self.buf)
            .map_err(|_| damaged())?;
        self.counter = self.counter.checked_add(1).ok_or_else(damaged)?;
        if last {
            self.done = true;
        }
        Ok(())
    }
}

impl<R: Read> Read for DecryptReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.buf.len() {
            if self.done {
                return Ok(0);
            }
            self.next_chunk()?;
        }
        let n = (self.buf.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Decrypt the file at `src` into `dst`, streaming. `Err` says why in words
/// an admin can act on.
pub async fn decrypt_file(src: &std::path::Path, dst: &std::path::Path, pass: &str) -> Result<u64> {
    let mut f = std::fs::File::open(src)?;
    let header = read_header(&mut f)?.ok_or_else(|| Error::Storage("not an encrypted KairoX file".into()))?;
    let key = Key::open(&header, pass).await.map_err(Error::Storage)?;
    let mut r = DecryptReader::new(io::BufReader::with_capacity(1 << 20, f), key);
    let mut w = io::BufWriter::with_capacity(1 << 20, std::fs::File::create(dst)?);
    let n = io::copy(&mut r, &mut w).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => Error::Storage(DAMAGED.into()),
        _ => Error::from(e),
    })?;
    w.flush()?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn encrypt(data: &[u8], pass: &str) -> Vec<u8> {
        let key = Key::new(pass).await.unwrap();
        let mut w = EncryptWriter::new(Vec::new(), key).unwrap();
        // Odd write sizes cross chunk boundaries.
        for part in data.chunks(1000) {
            w.write_all(part).unwrap();
        }
        w.finish().unwrap()
    }

    async fn decrypt(file: &[u8], pass: &str) -> std::result::Result<Vec<u8>, String> {
        let mut r = file;
        let h = read_header(&mut r).unwrap().ok_or("not encrypted")?;
        let key = Key::open(&h, pass).await?;
        let mut out = Vec::new();
        DecryptReader::new(r, key).read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }

    #[tokio::test]
    async fn round_trip_sizes() {
        for n in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK, 3 * CHUNK + 17] {
            let data: Vec<u8> = (0..n).map(|i| (i * 31 % 251) as u8).collect();
            let file = encrypt(&data, "correct horse battery").await;
            assert!(is_encrypted(&file));
            assert_eq!(file.len(), HEADER + n + (n / CHUNK + 1) * TAG, "size {n}");
            assert_eq!(decrypt(&file, "correct horse battery").await.unwrap(), data, "size {n}");
        }
    }

    #[tokio::test]
    async fn wrong_passphrase_and_damage() {
        let data = vec![7u8; 2 * CHUNK + 5];
        let file = encrypt(&data, "correct horse battery").await;
        assert_eq!(decrypt(&file, "wrong horse battery").await.unwrap_err(), WRONG_PASSPHRASE);

        // Cut at a chunk boundary: the last-chunk flag is missing.
        let cut = &file[..HEADER + CHUNK + TAG];
        assert_eq!(decrypt(cut, "correct horse battery").await.unwrap_err(), DAMAGED);
        // Cut in the middle of a chunk.
        assert_eq!(decrypt(&file[..file.len() - 3], "correct horse battery").await.unwrap_err(), DAMAGED);
        // A flipped bit.
        let mut bad = file.clone();
        bad[HEADER + 10] ^= 1;
        assert_eq!(decrypt(&bad, "correct horse battery").await.unwrap_err(), DAMAGED);
        // Bytes after the last chunk turn it into a full chunk without the flag.
        let mut longer = file.clone();
        longer.extend_from_slice(&[0u8; 32]);
        assert!(decrypt(&longer, "correct horse battery").await.is_err());
        // A plain file is not mistaken for an encrypted one.
        assert!(read_header(&mut &b"{\"name\":\"x\"}"[..]).unwrap().is_none());
    }
}
