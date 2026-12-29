//! Connecting two devices, once. Neither knows the other's key, so whoever
//! sits between them could offer each its own. Both therefore show a number
//! made from the two keys as each sees them and from a random part of each
//! side. The asker is held to its part before it hears the other's, so
//! nobody can try parts until the numbers happen to be the same: someone
//! between them has one chance in a million, and people looking on.

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};

use super::identity::Print;

pub fn nonce() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

fn digest(what: &str, asker: Print, answerer: Print, parts: &[&str]) -> Result<[u8; 32]> {
    let mut h = Sha256::new();
    h.update(what);
    h.update(asker.0);
    h.update(answerer.0);
    for p in parts {
        // As long as each other, so none can run into the next.
        let part: [u8; 32] = match hex::decode(p).map(|p| p.try_into()) {
            Ok(Ok(p)) => p,
            _ => bail!("that isn’t how godl asks"),
        };
        h.update(part);
    }
    Ok(h.finalize().into())
}

pub fn commit(asker: Print, answerer: Print, part: &str) -> Result<String> {
    digest("godl pairing 1", asker, answerer, &[part]).map(hex::encode)
}

/// The number both show, as six digits.
pub fn number(asker: Print, answerer: Print, asked: &str, answered: &str) -> Result<String> {
    let d = digest("godl number 1", asker, answerer, &[asked, answered])?;
    let n = u64::from_be_bytes(d[..8].try_into().expect("eight of them"));
    Ok(format!("{:06}", n % 1_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_hangs_on_all_of_it() {
        let (a, b, m) = (Print([1; 32]), Print([2; 32]), Print([3; 32]));
        let (x, y) = (nonce(), nonce());
        let n = number(a, b, &x, &y).unwrap();
        assert!(n.len() == 6 && n.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(n, number(a, b, &x, &y).unwrap());
        let others = [number(m, b, &x, &y), number(a, m, &x, &y), number(a, b, &y, &x), number(b, a, &x, &y)];
        // One of them may be the same by chance, but not all.
        assert!(others.iter().filter(|o| *o.as_ref().unwrap() == n).count() < 2);
        assert_ne!(commit(a, b, &x).unwrap(), commit(m, b, &x).unwrap());
        assert!(number(a, b, "00", &y).is_err() && commit(a, b, "zz").is_err());
    }
}
