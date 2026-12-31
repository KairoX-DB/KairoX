//! Array values on the wire.

use crate::proto::NumberArray;
use kairox_core::Array;

impl From<&Array> for NumberArray {
    fn from(a: &Array) -> NumberArray {
        match a {
            Array::Long(v) => NumberArray { longs: v.clone(), doubles: vec![] },
            Array::Double(v) => NumberArray { longs: vec![], doubles: v.clone() },
        }
    }
}

impl TryFrom<&NumberArray> for Array {
    type Error = String;

    fn try_from(a: &NumberArray) -> Result<Array, String> {
        match (a.longs.is_empty(), a.doubles.is_empty()) {
            (false, false) => Err("an array holds whole numbers or decimals, not both".into()),
            (true, false) => Ok(Array::Double(a.doubles.clone())),
            _ => Ok(Array::Long(a.longs.clone())),
        }
    }
}
