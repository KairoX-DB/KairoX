//! Compressed point blocks (Gorilla encoding, ADR 0019).
//!
//! A block holds the points of one series in one closed time window, in
//! time order, one point per timestamp. Only series whose values in the
//! window are all longs or all doubles are packed; booleans and text stay
//! one row per point (they are rare, and text does not compress this way).
//!
//! ```text
//! u8 version (1) | u8 kind (0 long, 1 double) | u8 flags | varint count | bits
//! flags: bit 0 quality codes follow each value, bit 1 server timestamps follow
//! bits, most significant first, per point:
//!   timestamp: the first as 64 bits, then delta-of-delta (wrapping) as a
//!              signed bucket (below)
//!   long:      the first as 64 bits, then delta-of-delta, signed bucket
//!   double:    the first as 64 bits, then Gorilla XOR with the previous:
//!              '0' same bits; '10' + the meaningful bits inside the previous
//!              leading/trailing zero window; '11' + 6 bits leading zeros +
//!              6 bits (length - 1) + length bits
//!   quality:   (flag 0) '0' same as the previous (good before the first),
//!              '1' + 2-bit code
//!   server ts: (flag 1) '0' none, '1' + (server ts - ts) as a signed bucket
//! signed bucket of v (zigzag z): '0' z = 0; '10' + 7 bits; '110' + 9 bits;
//!   '1110' + 12 bits; '11110' + 32 bits; '11111' + 64 bits
//! ```
//!
//! Every value, NaN payloads and -0.0 included, comes back bit for bit.

use kairox_core::{Point, Quality, Timestamp, Value};
use kairox_storage::stream::Chunk;

pub const VERSION: u8 = 1;
const KIND_LONG: u8 = 0;
const KIND_DOUBLE: u8 = 1;
const FLAG_QUALITY: u8 = 1;
const FLAG_SERVER_TS: u8 = 2;
/// Kind double only: one bit per point follows, set for a long.
const FLAG_LONGS: u8 = 4;
/// Longs up to this size are exact as doubles.
const EXACT: u64 = 1 << 53;
/// Most points in one block. Windows with more stay one row per point.
pub const MAX_POINTS: usize = 500_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockError(pub &'static str);

impl std::fmt::Display for BlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "bad point block: {}", self.0)
    }
}

struct BitWriter {
    out: Vec<u8>,
    /// Bits used in the last byte (0 = start a new byte).
    used: u32,
}

impl BitWriter {
    fn bit(&mut self, b: bool) {
        if self.used == 0 {
            self.out.push(0);
        }
        if b {
            *self.out.last_mut().expect("byte") |= 0x80 >> self.used;
        }
        self.used = (self.used + 1) % 8;
    }

    /// The low `n` bits of `v`, most significant first.
    fn bits(&mut self, v: u64, n: u32) {
        for i in (0..n).rev() {
            self.bit(v >> i & 1 == 1);
        }
    }

    fn signed(&mut self, v: i64) {
        let z = ((v << 1) ^ (v >> 63)) as u64;
        if z == 0 {
            self.bit(false);
        } else if z < 1 << 7 {
            self.bits(0b10, 2);
            self.bits(z, 7);
        } else if z < 1 << 9 {
            self.bits(0b110, 3);
            self.bits(z, 9);
        } else if z < 1 << 12 {
            self.bits(0b1110, 4);
            self.bits(z, 12);
        } else if z < 1 << 32 {
            self.bits(0b11110, 5);
            self.bits(z, 32);
        } else {
            self.bits(0b11111, 5);
            self.bits(z, 64);
        }
    }
}

struct BitReader<'a> {
    buf: &'a [u8],
    /// Bits read so far, and in all.
    pos: usize,
    end: usize,
}

const SHORT: BlockError = BlockError("cut short");

impl<'a> BitReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        BitReader { buf, pos: 0, end: buf.len() * 8 }
    }

    /// The next 64 bits, most significant first, zeros past the end.
    #[inline(always)]
    fn peek(&self) -> u64 {
        let (byte, shift) = (self.pos / 8, self.pos % 8);
        if let Some(b) = self.buf.get(byte..byte + 9) {
            let head = u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            return head << shift | u64::from(b[8]) >> (8 - shift);
        }
        let mut b = [0u8; 16];
        let rest = &self.buf[byte.min(self.buf.len())..];
        b[..rest.len()].copy_from_slice(rest);
        (u128::from_be_bytes(b) << shift >> 64) as u64
    }

    #[inline(always)]
    fn skip(&mut self, n: usize) -> Result<(), BlockError> {
        self.pos += n;
        if self.pos > self.end { Err(SHORT) } else { Ok(()) }
    }

    #[inline(always)]
    fn bit(&mut self) -> Result<bool, BlockError> {
        Ok(self.bits(1)? != 0)
    }

    /// `n` bits, 1 to 64.
    #[inline(always)]
    fn bits(&mut self, n: u32) -> Result<u64, BlockError> {
        let v = self.peek() >> (64 - n);
        self.skip(n as usize)?;
        Ok(v)
    }

    #[inline(always)]
    fn signed(&mut self) -> Result<i64, BlockError> {
        let w = self.peek();
        let z = match w.leading_ones() {
            0 => {
                self.skip(1)?;
                return Ok(0);
            }
            1 => {
                self.skip(9)?;
                w << 2 >> 57
            }
            2 => {
                self.skip(12)?;
                w << 3 >> 55
            }
            3 => {
                self.skip(16)?;
                w << 4 >> 52
            }
            4 => {
                self.skip(37)?;
                w << 5 >> 32
            }
            _ => {
                self.skip(5)?;
                self.bits(64)?
            }
        };
        Ok((z >> 1) as i64 ^ -((z & 1) as i64))
    }

    /// Up to `max` zero bits in a row, at most 64 at a time.
    #[inline(always)]
    fn zeros(&mut self, max: usize) -> usize {
        let n = (self.peek().leading_zeros() as usize).min(max).min(self.end - self.pos);
        self.pos += n;
        n
    }
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(buf: &[u8], pos: &mut usize) -> Result<u64, BlockError> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *buf.get(*pos).ok_or(SHORT)?;
        *pos += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(BlockError("bad count"))
}

/// Why points cannot be packed into one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotPacked {
    Empty,
    /// Booleans, text, or longs and doubles mixed.
    Kind,
    /// Not strictly in time order.
    Order,
    TooMany,
}

/// Encode points (strictly increasing timestamps, all longs or all doubles).
pub fn encode(points: &[Point]) -> Result<Vec<u8>, NotPacked> {
    let first = points.first().ok_or(NotPacked::Empty)?;
    if points.len() > MAX_POINTS {
        return Err(NotPacked::TooMany);
    }
    if points.iter().any(|p| !matches!(p.value, Value::Long(_) | Value::Double(_))) {
        return Err(NotPacked::Kind);
    }
    let longs = points.iter().filter(|p| matches!(p.value, Value::Long(_))).count();
    let kind = if longs == points.len() { KIND_LONG } else { KIND_DOUBLE };
    let mut flags = 0;
    if kind == KIND_DOUBLE && longs > 0 {
        if points.iter().any(|p| matches!(p.value, Value::Long(v) if v.unsigned_abs() > EXACT)) {
            return Err(NotPacked::Kind);
        }
        flags |= FLAG_LONGS;
    }
    for (i, p) in points.iter().enumerate() {
        if i > 0 && p.ts <= points[i - 1].ts {
            return Err(NotPacked::Order);
        }
        if p.quality != Quality::Good {
            flags |= FLAG_QUALITY;
        }
        if p.server_ts.is_some() {
            flags |= FLAG_SERVER_TS;
        }
    }
    let mut out = vec![VERSION, kind, flags];
    put_varint(&mut out, points.len() as u64);
    let mut w = BitWriter { out, used: 0 };
    // Timestamps.
    w.bits(first.ts as u64, 64);
    let mut prev = first.ts;
    let mut prev_delta = 0i64;
    for p in &points[1..] {
        let delta = p.ts.wrapping_sub(prev);
        w.signed(delta.wrapping_sub(prev_delta));
        prev = p.ts;
        prev_delta = delta;
    }
    // Values.
    match kind {
        KIND_LONG => {
            let v = |p: &Point| match p.value {
                Value::Long(v) => v,
                _ => 0,
            };
            let mut prev = v(first);
            w.bits(prev as u64, 64);
            let mut prev_delta = 0i64;
            for p in &points[1..] {
                let cur = v(p);
                let delta = cur.wrapping_sub(prev);
                w.signed(delta.wrapping_sub(prev_delta));
                prev = cur;
                prev_delta = delta;
            }
        }
        _ => {
            let v = |p: &Point| match p.value {
                Value::Double(v) => v.to_bits(),
                Value::Long(v) => (v as f64).to_bits(),
                _ => 0,
            };
            let mut prev = v(first);
            w.bits(prev, 64);
            // Leading and trailing zeros of the last window written.
            let mut window: Option<(u32, u32)> = None;
            for p in &points[1..] {
                let cur = v(p);
                let x = cur ^ prev;
                prev = cur;
                if x == 0 {
                    w.bit(false);
                    continue;
                }
                w.bit(true);
                let (lead, trail) = (x.leading_zeros(), x.trailing_zeros());
                match window {
                    Some((pl, pt)) if lead >= pl && trail >= pt => {
                        w.bit(false);
                        w.bits(x >> pt, 64 - pl - pt);
                    }
                    _ => {
                        w.bit(true);
                        let len = 64 - lead - trail;
                        w.bits(u64::from(lead), 6);
                        w.bits(u64::from(len - 1), 6);
                        w.bits(x >> trail, len);
                        window = Some((lead, trail));
                    }
                }
            }
        }
    }
    if flags & FLAG_QUALITY != 0 {
        let mut prev = Quality::Good;
        for p in points {
            if p.quality == prev {
                w.bit(false);
            } else {
                w.bit(true);
                w.bits(u64::from(p.quality.code()), 2);
                prev = p.quality;
            }
        }
    }
    if flags & FLAG_SERVER_TS != 0 {
        for p in points {
            match p.server_ts {
                None => w.bit(false),
                Some(st) => {
                    w.bit(true);
                    w.signed(st.wrapping_sub(p.ts));
                }
            }
        }
    }
    if flags & FLAG_LONGS != 0 {
        for p in points {
            w.bit(matches!(p.value, Value::Long(_)));
        }
    }
    Ok(w.out)
}

/// The values of a block.
enum Column {
    Longs(Vec<i64>),
    Doubles(Vec<f64>),
}

/// Quality and server timestamp per point; which doubles were longs.
type Extras = (Vec<Quality>, Vec<Option<Timestamp>>, Vec<bool>);

/// Decode a block written by [`encode`].
pub fn decode(buf: &[u8]) -> Result<Vec<Point>, BlockError> {
    decode_chunk(buf).map(Chunk::into_points)
}

/// Decode a block written by [`encode`], plain numbers as columns.
pub fn decode_chunk(buf: &[u8]) -> Result<Chunk, BlockError> {
    let (ts, column, extras) = decode_columns(buf)?;
    let Some((quality, server, longs)) = extras else {
        return Ok(match column {
            Column::Longs(v) => Chunk::Longs(ts, v),
            Column::Doubles(v) => Chunk::Doubles(ts, v),
        });
    };
    let values: Vec<Value> = match column {
        Column::Longs(v) => v.into_iter().map(Value::Long).collect(),
        Column::Doubles(v) if longs.is_empty() => v.into_iter().map(Value::Double).collect(),
        Column::Doubles(v) => {
            v.into_iter().zip(longs).map(|(v, l)| if l { Value::Long(v as i64) } else { Value::Double(v) }).collect()
        }
    };
    let points = ts.into_iter().zip(values).zip(quality).zip(server);
    Ok(Chunk::Points(
        points.map(|(((ts, value), quality), server_ts)| Point { ts, value, quality, server_ts }).collect(),
    ))
}

fn decode_columns(buf: &[u8]) -> Result<(Vec<Timestamp>, Column, Option<Extras>), BlockError> {
    if buf.len() < 4 {
        return Err(SHORT);
    }
    if buf[0] != VERSION {
        return Err(BlockError("unknown version"));
    }
    let kind = buf[1];
    let flags = buf[2];
    if kind > KIND_DOUBLE || flags & !(FLAG_QUALITY | FLAG_SERVER_TS | FLAG_LONGS) != 0 {
        return Err(BlockError("unknown kind or flags"));
    }
    let mut pos = 3;
    let n = get_varint(buf, &mut pos)? as usize;
    if n == 0 || n > MAX_POINTS {
        return Err(BlockError("bad count"));
    }
    let mut r = BitReader::new(&buf[pos..]);
    // At least one bit per point after the first, for timestamps and values.
    if (n - 1) * 2 + 128 > r.end {
        return Err(SHORT);
    }
    let mut ts: Vec<Timestamp> = Vec::with_capacity(n);
    let mut prev = r.bits(64)? as i64;
    ts.push(prev);
    let mut delta = 0i64;
    while ts.len() < n {
        // Zero bits: points at the same distance as the one before.
        let same = r.zeros(n - ts.len());
        for _ in 0..same {
            let cur = prev.wrapping_add(delta);
            if cur <= prev {
                return Err(BlockError("timestamps out of order"));
            }
            ts.push(cur);
            prev = cur;
        }
        if same == 0 {
            delta = delta.wrapping_add(r.signed()?);
            let cur = prev.wrapping_add(delta);
            if cur <= prev {
                return Err(BlockError("timestamps out of order"));
            }
            ts.push(cur);
            prev = cur;
        }
    }
    let column = if kind == KIND_LONG {
        let mut values = Vec::with_capacity(n);
        let mut prev = r.bits(64)? as i64;
        values.push(prev);
        let mut delta = 0i64;
        for _ in 1..n {
            delta = delta.wrapping_add(r.signed()?);
            prev = prev.wrapping_add(delta);
            values.push(prev);
        }
        Column::Longs(values)
    } else {
        let mut values = Vec::with_capacity(n);
        let mut prev = r.bits(64)?;
        values.push(f64::from_bits(prev));
        let mut window: Option<(u32, u32)> = None;
        for _ in 1..n {
            let w = r.peek();
            if w >> 63 == 0 {
                r.skip(1)?;
            } else if w >> 62 == 0b10 {
                r.skip(2)?;
                let (lead, trail) = window.ok_or(BlockError("xor window before any"))?;
                prev ^= r.bits(64 - lead - trail)? << trail;
            } else {
                r.skip(14)?;
                let lead = (w << 2 >> 58) as u32;
                let len = (w << 8 >> 58) as u32 + 1;
                if lead + len > 64 {
                    return Err(BlockError("bad xor window"));
                }
                let trail = 64 - lead - len;
                window = Some((lead, trail));
                prev ^= r.bits(len)? << trail;
            }
            values.push(f64::from_bits(prev));
        }
        Column::Doubles(values)
    };
    let extras = if flags == 0 {
        None
    } else {
        let mut quality = vec![Quality::Good; n];
        if flags & FLAG_QUALITY != 0 {
            let mut prev = Quality::Good;
            for q in quality.iter_mut() {
                if r.bit()? {
                    prev = Quality::from_code(r.bits(2)? as u8).ok_or(BlockError("unknown quality"))?;
                }
                *q = prev;
            }
        }
        let mut server = vec![None; n];
        if flags & FLAG_SERVER_TS != 0 {
            for (s, t) in server.iter_mut().zip(&ts) {
                if r.bit()? {
                    *s = Some(t.wrapping_add(r.signed()?));
                }
            }
        }
        let mut longs = Vec::new();
        if flags & FLAG_LONGS != 0 {
            longs.reserve(n);
            for _ in 0..n {
                longs.push(r.bit()?);
            }
        }
        Some((quality, server, longs))
    };
    // Only the padding of the last byte may be left.
    if r.end - r.pos >= 8 {
        return Err(BlockError("trailing bytes"));
    }
    Ok((ts, column, extras))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift64*: deterministic, so a failure reproduces from its seed.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    /// Bitwise equality: NaN payloads and the sign of zero count.
    fn same(a: &[Point], b: &[Point]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| {
                x.ts == y.ts
                    && x.quality == y.quality
                    && x.server_ts == y.server_ts
                    && match (&x.value, &y.value) {
                        (Value::Double(p), Value::Double(q)) => p.to_bits() == q.to_bits(),
                        (p, q) => p == q,
                    }
            })
    }

    const SPECIAL: [f64; 12] = [
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        5e-324,
        1.0,
    ];

    fn random_points(rng: &mut Rng, double: bool) -> Vec<Point> {
        let max = if rng.below(10) == 0 { 5000 } else { 200 };
        let n = 1 + rng.below(max) as usize;
        let mut ts = match rng.below(4) {
            0 => i64::MIN + rng.below(1000) as i64,
            1 => -(rng.below(1 << 40) as i64),
            _ => 1_700_000_000_000 + rng.below(1 << 30) as i64,
        };
        let step = 1 + rng.below(60_000) as i64;
        let mut base = rng.next() as f64 / 1e6;
        let mut lv = rng.next() as i64;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let value = if double {
                Value::Double(match rng.below(8) {
                    0 => SPECIAL[rng.below(SPECIAL.len() as u64) as usize],
                    1 => f64::from_bits(rng.next()),
                    // NaN with a random payload.
                    2 => f64::from_bits(0x7ff8_0000_0000_0000 | rng.below(1 << 51)),
                    3 => base,
                    _ => {
                        base += (rng.below(2000) as f64 - 1000.0) / 100.0;
                        base
                    }
                })
            } else {
                Value::Long(match rng.below(6) {
                    0 => [i64::MIN, i64::MAX, 0, -1, 1][rng.below(5) as usize],
                    1 => rng.next() as i64,
                    _ => {
                        lv = lv.wrapping_add(rng.below(200) as i64 - 100);
                        lv
                    }
                })
            };
            let quality = match rng.below(20) {
                0 => Quality::Bad,
                1 => Quality::Uncertain,
                _ => Quality::Good,
            };
            let server_ts = match rng.below(4) {
                0 => Some(rng.next() as i64),
                1 => Some(ts.wrapping_add(rng.below(5000) as i64)),
                _ => None,
            };
            out.push(Point { ts, value, quality, server_ts });
            // Regular steps, jitter, big gaps; never past i64::MAX.
            let gap = match rng.below(10) {
                0 => 1 + rng.below(1 << 40) as i64,
                1 => 1 + rng.below(1000) as i64,
                _ => step,
            };
            match ts.checked_add(gap) {
                Some(t) => ts = t,
                None => break,
            }
        }
        out
    }

    #[test]
    fn round_trips_random_blocks() {
        for seed in 1..=3000u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
            let double = seed % 2 == 0;
            let mut pts = random_points(&mut rng, double);
            if seed % 3 == 0 {
                for p in &mut pts {
                    p.quality = Quality::Good;
                    p.server_ts = None;
                }
            }
            let enc = encode(&pts).unwrap();
            let dec = decode(&enc).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
            assert!(same(&pts, &dec), "seed {seed}");
        }
    }

    #[test]
    fn extreme_timestamps_and_values() {
        let pts = vec![
            Point::new(i64::MIN, Value::Long(i64::MAX)),
            Point::new(-1, Value::Long(i64::MIN)),
            Point::new(0, Value::Long(0)),
            Point::new(i64::MAX - 1, Value::Long(-1)),
            Point::new(i64::MAX, Value::Long(i64::MAX)),
        ];
        assert!(same(&decode(&encode(&pts).unwrap()).unwrap(), &pts));
        let d: Vec<Point> = SPECIAL.iter().enumerate().map(|(i, v)| Point::new(i as i64, Value::Double(*v))).collect();
        assert!(same(&decode(&encode(&d).unwrap()).unwrap(), &d));
        let one = vec![Point::with_quality(5, Value::Double(f64::NAN), Quality::Bad).at_server(Some(i64::MIN))];
        assert!(same(&decode(&encode(&one).unwrap()).unwrap(), &one));
    }

    #[test]
    fn regular_data_is_small() {
        // One value a second, a slowly moving sensor: about 1 to 2 bytes a point.
        let pts: Vec<Point> = (0..3600)
            .map(|i| Point::new(1_700_000_000_000 + i * 1000, Value::Double(20.0 + ((i / 60) as f64) * 0.25)))
            .collect();
        let enc = encode(&pts).unwrap();
        assert!(enc.len() < 3600 / 2, "{} bytes", enc.len());
        let longs: Vec<Point> = (0..3600).map(|i| Point::new(i * 1000, Value::Long(1000 + i % 7))).collect();
        assert!(encode(&longs).unwrap().len() < 3600 * 2);
    }

    #[test]
    fn refuses_what_it_cannot_pack() {
        assert_eq!(encode(&[]), Err(NotPacked::Empty));
        assert_eq!(encode(&[Point::new(1, Value::Bool(true))]), Err(NotPacked::Kind));
        assert_eq!(encode(&[Point::new(1, Value::text("on"))]), Err(NotPacked::Kind));
        assert_eq!(encode(&[Point::new(1, Value::Long(1)), Point::new(2, Value::Double(1.0))]), Err(NotPacked::Kind));
        assert_eq!(encode(&[Point::new(2, Value::Long(1)), Point::new(2, Value::Long(1))]), Err(NotPacked::Order));
        assert_eq!(encode(&[Point::new(3, Value::Long(1)), Point::new(2, Value::Long(1))]), Err(NotPacked::Order));
    }

    #[test]
    fn corrupt_blocks_are_errors_not_panics() {
        let mut rng = Rng(77);
        for i in 0..2000 {
            let pts = random_points(&mut rng, i % 2 == 0);
            let mut enc = encode(&pts).unwrap();
            match rng.below(3) {
                0 => enc.truncate(rng.below(enc.len() as u64) as usize),
                1 => {
                    let j = rng.below(enc.len() as u64) as usize;
                    enc[j] ^= 1 << rng.below(8);
                }
                _ => enc.push(rng.next() as u8),
            }
            // Must not panic; may decode to something else when a value bit flipped.
            if let Ok(got) = decode(&enc) {
                assert!(got.windows(2).all(|w| w[0].ts < w[1].ts));
            }
        }
        assert!(decode(&[9, 0, 0, 1]).is_err());
        assert!(decode(&[VERSION, 0, 0, 0]).is_err(), "zero points");
    }
}
