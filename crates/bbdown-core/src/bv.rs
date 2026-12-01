//! Bidirectional `av` < `BV` conversion (port of `BilibiliBvConverter`).

const XOR_CODE: i64 = 23_442_827_791_579;
const MASK_CODE: i64 = (1i64 << 51) - 1;
const MAX_AID: i64 = MASK_CODE + 1;
const BASE: i64 = 58;
const BV_LEN: usize = 9;
const ALPHABET: &[u8] = b"FcwAPNKTMug3GV5Lj7EJnHpWsx4tb8haYeviqBz6rkCy12mUSDQX9RdoZf";

fn rev_index(b: u8) -> Option<i64> {
    ALPHABET.iter().position(|c| *c == b).map(|p| p as i64)
}

/// `av` -> `BV1xxxxxxxxx`
pub fn encode(avid: i64) -> String {
    assert!(avid > 0 && avid < MAX_AID, "avid {avid} out of range");
    let mut bvid = [0u8; BV_LEN];
    let mut tmp = (MAX_AID | avid) ^ XOR_CODE;
    for i in (0..BV_LEN).rev() {
        bvid[i] = ALPHABET[(tmp % BASE) as usize];
        tmp /= BASE;
    }
    bvid.swap(0, 6);
    bvid.swap(1, 4);
    format!("BV1{}", String::from_utf8_lossy(&bvid))
}

/// `BV1xxxxxxxxx` -> `av`
pub fn decode(bvid: &str) -> Option<i64> {
    let raw = bvid
        .strip_prefix("BV1")
        .or_else(|| bvid.strip_prefix("bv1"))?;
    if raw.len() != BV_LEN {
        return None;
    }
    let mut buf = [0u8; BV_LEN];
    for (i, b) in raw.bytes().enumerate() {
        buf[i] = b;
    }
    buf.swap(0, 6);
    buf.swap(1, 4);
    let mut avid: i64 = 0;
    for b in buf {
        avid = avid * BASE + rev_index(b)?;
    }
    Some((avid & MASK_CODE) ^ XOR_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_pair() {
        assert_eq!(decode("BV17x411w7KC"), Some(170001));
        assert_eq!(encode(170001), "BV17x411w7KC");
    }

    #[test]
    fn roundtrip() {
        for aid in [1i64, 2, 999, 170001, 8_000_000, 11_314_514] {
            let bv = encode(aid);
            assert_eq!(decode(&bv), Some(aid), "{aid} -> {bv}");
        }
    }

    #[test]
    fn invalid() {
        assert_eq!(decode("BV1"), None);
        assert_eq!(decode("BV1!!!!!!!!!"), None);
    }
}
