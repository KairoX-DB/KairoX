//! Compact binary encoding of [`WriteBatch`]es for WAL records.
//!
//! ```text
//! u8 version (3, or 4 with arrays; 1 and 2 are still read) | u32 batch count
//! per batch: str name | u16 tag count | (str key, str value)* | u32 point count
//! per point: i64 timestamp | u8 flags | value
//!   flags: bits 0-3 kind, bits 4-5 quality
//!   (0 good, 1 uncertain, 2 bad; always 0 in version 1), bit 6: an i64
//!   server timestamp follows the flags (version 3)
//!   value by kind: 0 long, 1 double: 8 bytes; 2 bool: 1 byte;
//!   3 text: str (kinds 2 and 3 from version 3); 4 array: u32 length + blob
//!   ([`kairox_core::array`], from version 4)
//! str = u32 length + UTF-8 bytes; all integers little endian
//! ```

use kairox_core::{Point, Quality, Value, WriteBatch};
use std::io;

/// Written when no value is an array, so that older servers of a cluster in
/// the middle of an update still read it.
const VERSION: u8 = 3;
const VERSION_ARRAYS: u8 = 4;
/// Flags bit: a server timestamp follows.
const SERVER_TS: u8 = 0x40;
/// Smallest encoded point: timestamp, flags, a bool.
const MIN_POINT: usize = 10;

pub fn encode(batches: &[WriteBatch]) -> Vec<u8> {
    let size: usize = batches
        .iter()
        .map(|b| {
            16 + b.name.len() + b.tags.iter().map(|(k, v)| 8 + k.len() + v.len()).sum::<usize>() + b.points.len() * 17
        })
        .sum();
    let mut out = Vec::with_capacity(5 + size);
    let arrays = batches.iter().flat_map(|b| &b.points).any(|p| matches!(p.value, Value::Array(_)));
    out.push(if arrays { VERSION_ARRAYS } else { VERSION });
    out.extend_from_slice(&(batches.len() as u32).to_le_bytes());
    for b in batches {
        put_str(&mut out, &b.name);
        out.extend_from_slice(&(b.tags.len() as u16).to_le_bytes());
        for (k, v) in &b.tags {
            put_str(&mut out, k);
            put_str(&mut out, v);
        }
        out.extend_from_slice(&(b.points.len() as u32).to_le_bytes());
        for p in &b.points {
            out.extend_from_slice(&p.ts.to_le_bytes());
            let kind = match &p.value {
                Value::Long(_) => 0,
                Value::Double(_) => 1,
                Value::Bool(_) => 2,
                Value::Text(_) => 3,
                Value::Array(_) => 4,
            };
            let st = if p.server_ts.is_some() { SERVER_TS } else { 0 };
            out.push(kind | p.quality.code() << 4 | st);
            if let Some(st) = p.server_ts {
                out.extend_from_slice(&st.to_le_bytes());
            }
            match &p.value {
                Value::Long(l) => out.extend_from_slice(&l.to_le_bytes()),
                Value::Double(d) => out.extend_from_slice(&d.to_le_bytes()),
                Value::Bool(b) => out.push(u8::from(*b)),
                Value::Text(t) => put_str(&mut out, t),
                Value::Array(a) => {
                    let b = a.to_bytes();
                    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
                    out.extend_from_slice(&b);
                }
            }
        }
    }
    out
}

pub fn decode(buf: &[u8]) -> io::Result<Vec<WriteBatch>> {
    let mut r = Reader { buf, pos: 0 };
    if !matches!(r.u8()?, 1..=VERSION_ARRAYS) {
        return Err(bad("unknown wal record version"));
    }
    let n = r.u32()? as usize;
    let mut out = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let name = r.str()?;
        let nt = r.u16()? as usize;
        let mut tags = kairox_core::Tags::new();
        for _ in 0..nt {
            let k = r.str()?;
            let v = r.str()?;
            tags.insert(k, v);
        }
        let np = r.u32()? as usize;
        if np.saturating_mul(MIN_POINT) > buf.len() - r.pos {
            return Err(bad("point count exceeds record"));
        }
        let mut points = Vec::with_capacity(np);
        for _ in 0..np {
            let ts = r.i64()?;
            let flags = r.u8()?;
            let quality = Quality::from_code(flags >> 4 & 3).ok_or_else(|| bad("unknown quality"))?;
            let server_ts = if flags & SERVER_TS != 0 { Some(r.i64()?) } else { None };
            if flags & 0x80 != 0 {
                return Err(bad("unknown flags"));
            }
            let value = match flags & 0x0f {
                0 => Value::Long(r.i64()?),
                1 => Value::Double(f64::from_le_bytes(r.take(8)?.try_into().expect("8 bytes"))),
                2 => Value::Bool(r.u8()? != 0),
                3 => Value::Text(r.str()?.into()),
                4 => {
                    let n = r.u32()? as usize;
                    Value::Array(kairox_core::Array::from_bytes(r.take(n)?).ok_or_else(|| bad("invalid array"))?.into())
                }
                _ => return Err(bad("unknown value kind")),
            };
            points.push(Point { ts, value, quality, server_ts });
        }
        out.push(WriteBatch { name, tags, points });
    }
    Ok(out)
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len()).ok_or_else(|| bad("truncated record"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn i64(&mut self) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
    fn str(&mut self) -> io::Result<String> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| bad("invalid utf-8"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let b = vec![
            WriteBatch {
                name: "cpu.load".into(),
                tags: [("host".to_string(), "a".to_string()), ("dc".to_string(), "x".to_string())].into(),
                points: vec![
                    Point::new(1, Value::Long(-5)),
                    Point::with_quality(2, Value::Double(2.5), Quality::Bad),
                    Point::with_quality(3, Value::Double(f64::MAX), Quality::Uncertain),
                    Point::new(4, Value::Bool(true)),
                    Point::with_quality(5, Value::text("STOPPED ✓"), Quality::Bad),
                    Point::new(6, Value::text("")),
                    Point::new(7, Value::Long(1)).at_server(Some(8)),
                    Point::with_quality(8, Value::text("x"), Quality::Uncertain).at_server(Some(-1)),
                ],
            },
            WriteBatch { name: "m".into(), tags: [("k".to_string(), "v".to_string())].into(), points: vec![] },
        ];
        assert_eq!(decode(&encode(&b)).unwrap(), b);
        assert_eq!(encode(&b)[0], VERSION, "older servers read records without arrays");
    }

    #[test]
    fn arrays() {
        use kairox_core::Array;
        let b = vec![WriteBatch {
            name: "spectrum".into(),
            tags: [("k".to_string(), "v".to_string())].into(),
            points: vec![
                Point::new(1, Value::Array(Array::Long(vec![1, 2, 300]).into())),
                Point::with_quality(2, Value::Array(Array::Double(vec![0.1, 2.0]).into()), Quality::Bad)
                    .at_server(Some(9)),
                Point::new(3, Value::Long(1)),
            ],
        }];
        let e = encode(&b);
        assert_eq!(e[0], VERSION_ARRAYS);
        assert_eq!(decode(&e).unwrap(), b);
        assert!(decode(&e[..e.len() - 20]).is_err());
    }

    #[test]
    fn reads_version_1_records() {
        // A version 1 record (before quality codes): one batch "m", no tags, one long point.
        let mut v1 = vec![1u8];
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.push(b'm');
        v1.extend_from_slice(&0u16.to_le_bytes());
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.extend_from_slice(&7i64.to_le_bytes());
        v1.push(0);
        v1.extend_from_slice(&42i64.to_le_bytes());
        let got = decode(&v1).unwrap();
        assert_eq!(got[0].points, vec![Point::new(7, Value::Long(42))]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[1, 1, 0, 0, 0, 200]).is_err());
        let mut e = encode(&[WriteBatch {
            name: "m".into(),
            tags: Default::default(),
            points: vec![Point::new(1, Value::Long(1))],
        }]);
        e.truncate(e.len() - 3);
        assert!(decode(&e).is_err());
    }
}
