//! One-dimensional number arrays: a value such as a spectrum or a waveform.
//!
//! Stored as one blob per value ([`Array::to_bytes`]):
//!
//! ```text
//! u8 version (1) | u8 element code | elements, little endian
//!   code: 0 i64, 1 f64, 2 f32, 3 i32, 4 i16, 5 i8
//! ```
//!
//! The narrowest element that keeps every number exactly is chosen, so
//! 1,000 readings of a 12-bit converter take 2 KB instead of 8 KB.

use serde::{Deserialize, Serialize};

/// Most elements of one array.
pub const MAX_ARRAY_LEN: usize = 65_536;

const VERSION: u8 = 1;

/// The numbers of an array: whole numbers, or decimals when any is one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Array {
    Long(Vec<i64>),
    Double(Vec<f64>),
}

macro_rules! narrow {
    ($out:ident, $v:ident, $code:literal, $t:ty) => {{
        $out.push($code);
        $v.iter().for_each(|x| $out.extend_from_slice(&(*x as $t).to_le_bytes()));
    }};
}

macro_rules! widen {
    ($b:ident, $t:ty, $to:ty) => {{
        const N: usize = std::mem::size_of::<$t>();
        if !$b.len().is_multiple_of(N) {
            return None;
        }
        $b.chunks_exact(N).map(|c| <$t>::from_le_bytes(c.try_into().expect("exact chunk")) as $to).collect()
    }};
}

impl Array {
    pub fn len(&self) -> usize {
        match self {
            Array::Long(v) => v.len(),
            Array::Double(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Why this array cannot be stored, if so.
    pub fn check(&self) -> Result<(), String> {
        if self.is_empty() {
            return Err("an array needs at least one number".into());
        }
        if self.len() > MAX_ARRAY_LEN {
            return Err(format!("an array holds at most {MAX_ARRAY_LEN} numbers, not {}", self.len()));
        }
        match self {
            Array::Double(v) if v.iter().any(|x| !x.is_finite()) => Err("an array holds only finite numbers".into()),
            _ => Ok(()),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + self.len() * 8);
        out.push(VERSION);
        match self {
            Array::Long(v) => {
                let fits = |lo: i64, hi: i64| v.iter().all(|x| (lo..=hi).contains(x));
                if fits(i8::MIN.into(), i8::MAX.into()) {
                    narrow!(out, v, 5, i8)
                } else if fits(i16::MIN.into(), i16::MAX.into()) {
                    narrow!(out, v, 4, i16)
                } else if fits(i32::MIN.into(), i32::MAX.into()) {
                    narrow!(out, v, 3, i32)
                } else {
                    narrow!(out, v, 0, i64)
                }
            }
            Array::Double(v) => {
                if v.iter().all(|x| f64::from(*x as f32).to_bits() == x.to_bits()) {
                    narrow!(out, v, 2, f32)
                } else {
                    narrow!(out, v, 1, f64)
                }
            }
        }
        out
    }

    /// `None`: not written by [`Array::to_bytes`], or by a newer version.
    pub fn from_bytes(b: &[u8]) -> Option<Array> {
        let [VERSION, code, b @ ..] = b else { return None };
        Some(match code {
            0 => Array::Long(widen!(b, i64, i64)),
            1 => Array::Double(widen!(b, f64, f64)),
            2 => Array::Double(widen!(b, f32, f64)),
            3 => Array::Long(widen!(b, i32, i64)),
            4 => Array::Long(widen!(b, i16, i64)),
            5 => Array::Long(widen!(b, i8, i64)),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_round_trip_in_the_smallest_element() {
        for (a, size) in [
            (Array::Long(vec![1, -128, 127]), 3),
            (Array::Long(vec![1, 128]), 4),
            (Array::Long(vec![1, 40_000]), 8),
            (Array::Long(vec![i64::MIN, i64::MAX]), 16),
            (Array::Double(vec![1.5, -0.0, 3.0]), 12),
            (Array::Double(vec![0.1, 2.0]), 16),
            (Array::Double(vec![f64::MAX]), 8),
        ] {
            let b = a.to_bytes();
            assert_eq!(b.len(), size + 2, "{a:?}");
            assert_eq!(Array::from_bytes(&b), Some(a));
        }
        assert_eq!(Array::from_bytes(&[]), None);
        assert_eq!(Array::from_bytes(&[2, 0]), None, "a newer version");
        assert_eq!(Array::from_bytes(&[1, 9, 0]), None, "an unknown element");
        assert_eq!(Array::from_bytes(&[1, 4, 0]), None, "half an element");
    }

    #[test]
    fn limits() {
        assert!(Array::Long(vec![]).check().is_err());
        assert!(Array::Long(vec![0; MAX_ARRAY_LEN]).check().is_ok());
        assert!(Array::Long(vec![0; MAX_ARRAY_LEN + 1]).check().is_err());
        assert!(Array::Double(vec![f64::NAN]).check().is_err());
    }
}
