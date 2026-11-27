// SPDX-License-Identifier: AGPL-3.0-or-later
//! Video FEC: Cauchy Reed-Solomon over GF(2^8) (polynomial 0x11d). Coding row i, column j is
//! 1 / (i XOR (m + j)) — jerasure's original Cauchy matrix, as chiaki-ng uses. Any k surviving
//! units of the k + m rebuild the lost source units.

use anyhow::{bail, Result};

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf {
    fn new() -> Gf {
        let (mut exp, mut log) = ([0u8; 512], [0u8; 256]);
        let mut x: u16 = 1;
        for i in 0..255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Gf { exp, log }
    }
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 { 0 } else { self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize] }
    }
    fn inv(&self, a: u8) -> u8 { self.exp[255 - self.log[a as usize] as usize] }
}

fn gf() -> &'static Gf {
    static G: std::sync::OnceLock<Gf> = std::sync::OnceLock::new();
    G.get_or_init(Gf::new)
}

fn row(r: usize, k: usize, m: usize) -> Vec<u8> {
    if r < k {
        let mut v = vec![0u8; k];
        v[r] = 1;
        v
    } else {
        (0..k).map(|j| gf().inv(((r - k) ^ (m + j)) as u8)).collect()
    }
}

fn invert(mut a: Vec<Vec<u8>>) -> Option<Vec<Vec<u8>>> {
    let g = gf();
    let n = a.len();
    let mut inv: Vec<Vec<u8>> = (0..n).map(|i| { let mut r = vec![0u8; n]; r[i] = 1; r }).collect();
    for col in 0..n {
        let p = (col..n).find(|&r| a[r][col] != 0)?;
        a.swap(col, p);
        inv.swap(col, p);
        let f = g.inv(a[col][col]);
        for c in 0..n {
            a[col][c] = g.mul(a[col][c], f);
            inv[col][c] = g.mul(inv[col][c], f);
        }
        for r in 0..n {
            if r != col && a[r][col] != 0 {
                let f = a[r][col];
                for c in 0..n {
                    let (x, y) = (g.mul(f, a[col][c]), g.mul(f, inv[col][c]));
                    a[r][c] ^= x;
                    inv[r][c] ^= y;
                }
            }
        }
    }
    Some(inv)
}

/// Rebuild the erased source units of `units` (k + m of them, equal size).
pub fn decode(units: &mut [Vec<u8>], k: usize, m: usize, erasures: &[usize]) -> Result<()> {
    if units.len() != k + m {
        bail!("FEC: expected {} units, got {}", k + m, units.len());
    }
    if erasures.len() > m {
        bail!("FEC: {} lost, only {m} can be rebuilt", erasures.len());
    }
    let lost: Vec<usize> = erasures.iter().copied().filter(|&e| e < k).collect();
    if lost.is_empty() {
        return Ok(());
    }
    let size = units.iter().map(Vec::len).max().unwrap_or(0);
    let rows: Vec<usize> = (0..k + m).filter(|r| !erasures.contains(r)).take(k).collect();
    if rows.len() < k {
        bail!("FEC: not enough units");
    }
    let Some(inv) = invert(rows.iter().map(|&r| row(r, k, m)).collect()) else { bail!("FEC: singular") };
    let surviving: Vec<Vec<u8>> = rows.iter().map(|&r| { let mut u = units[r].clone(); u.resize(size, 0); u }).collect();
    for &d in &lost {
        let mut out = vec![0u8; size];
        for (c, s) in surviving.iter().enumerate() {
            let f = inv[d][c];
            if f != 0 {
                for (o, &b) in out.iter_mut().zip(s) {
                    *o ^= gf().mul(f, b);
                }
            }
        }
        units[d] = out;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// Known answers from chiaki-ng's test/fec_test_cases.inl: `k m erasures unit base64`.
    #[test]
    fn chiaki_vectors() {
        let mut n = 0;
        for line in include_str!("testdata/fec_vectors.txt").lines().filter(|l| !l.trim().is_empty()) {
            let p: Vec<&str> = line.split(' ').collect();
            let (k, m): (usize, usize) = (p[0].parse().unwrap(), p[1].parse().unwrap());
            let er: Vec<usize> = p[2].split(',').map(|e| e.parse().unwrap()).collect();
            let unit: usize = p[3].parse().unwrap();
            let data = base64::engine::general_purpose::STANDARD.decode(p[4].trim()).unwrap();
            let reference: Vec<Vec<u8>> = data.chunks(unit).map(<[u8]>::to_vec).collect();
            let mut units = reference.clone();
            for &e in &er {
                units[e] = vec![0x42; unit];
            }
            decode(&mut units, k, m, &er).unwrap();
            for i in 0..k {
                assert_eq!(units[i], reference[i], "vector {n}, unit {i}");
            }
            n += 1;
        }
        assert!(n >= 5, "read {n} vectors");
    }

    #[test]
    fn too_many_losses_is_an_error() {
        let mut u = vec![vec![0u8; 4]; 3];
        assert!(decode(&mut u, 2, 1, &[0, 1]).is_err());
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    pub fn gf_mul(a: u8, b: u8) -> u8 { super::gf().mul(a, b) }
    pub fn gf_inv(a: u8) -> u8 { super::gf().inv(a) }
}
