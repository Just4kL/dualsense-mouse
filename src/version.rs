//! Shared semver-like version parsing/comparison used by the updater, the
//! extension loader and release tooling (mirrored by unit tests).
//!
//! Compared to a naive string compare, prerelease identifiers are ordered
//! *naturally*: `beta-rc6 < beta-rc7 < beta-rc10` (digit runs inside an
//! identifier are compared numerically). Pure SemVer rules still apply:
//! numeric identifiers sort before alphanumeric ones, a shorter identical
//! prefix sorts first, and a release sorts after its prereleases.

use std::cmp::Ordering;

/// 1-3 numeric components, optional `-pre` identifiers and `+build` metadata
/// (ignored for ordering). A leading `v`/`V` is accepted for release tags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

impl Version {
    pub fn parse(input: &str) -> Option<Self> {
        let s = input.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        if s.is_empty() {
            return None;
        }
        let without_build = s.split('+').next().unwrap_or(s);
        if without_build.len() != s.len() {
            let build = s.split('+').nth(1).unwrap_or("");
            if build.is_empty()
                || !build
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            {
                return None;
            }
        }
        let (core, pre_part) = match without_build.find('-') {
            Some(i) => (&without_build[..i], Some(&without_build[i + 1..])),
            None => (without_build, None),
        };
        let mut nums = [0u64; 3];
        let parts: Vec<&str> = core.split('.').collect();
        if parts.is_empty() || parts.len() > 3 {
            return None;
        }
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) || part.len() > 9 {
                return None;
            }
            nums[i] = part.parse().ok()?;
        }
        let mut pre = Vec::new();
        if let Some(p) = pre_part {
            if p.is_empty() {
                return None;
            }
            for id in p.split('.') {
                if id.is_empty()
                    || id.len() > 64
                    || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
                pre.push(id.to_string());
            }
        }
        Some(Self {
            major: nums[0],
            minor: nums[1],
            patch: nums[2],
            pre,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }

    /// Numeric core only (x.y.z), ignoring any prerelease suffix — the
    /// compatibility rule for extensions' `min_app`: `0.2.0-alpha.1`
    /// satisfies `min_app = 0.2.0`.
    pub fn core(&self) -> (u64, u64, u64) {
        (self.major, self.minor, self.patch)
    }
}

/// Compare one prerelease identifier naturally: alternate non-digit and
/// digit runs; digit runs compare numerically. This makes `beta-rc6` <
/// `beta-rc10` while keeping `alpha` < `beta` and `rc1` < `rc1.patch`.
fn cmp_ident(a: &str, b: &str) -> Ordering {
    let a_num = !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit());
    let b_num = !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit());
    if a_num && b_num {
        let av: u128 = a.parse().unwrap_or(u128::MAX);
        let bv: u128 = b.parse().unwrap_or(u128::MAX);
        return av.cmp(&bv);
    }
    if a_num != b_num {
        return if a_num { Ordering::Less } else { Ordering::Greater };
    }
    // Alphanumeric identifiers: split into runs of digits / non-digits and
    // compare chunk-wise, digits numerically.
    let mut ai = a.as_bytes().iter().peekable();
    let mut bi = b.as_bytes().iter().peekable();
    loop {
        let a_chunk: Vec<u8> = {
            let Some(&first) = ai.peek() else { break };
            let digit = first.is_ascii_digit();
            let mut v = Vec::new();
            while let Some(&&c) = ai.peek() {
                if c.is_ascii_digit() != digit {
                    break;
                }
                v.push(c);
                ai.next();
            }
            v
        };
        let b_chunk: Vec<u8> = {
            let Some(&first) = bi.peek() else {
                return Ordering::Greater;
            };
            let digit = first.is_ascii_digit();
            let mut v = Vec::new();
            while let Some(&&c) = bi.peek() {
                if c.is_ascii_digit() != digit {
                    break;
                }
                v.push(c);
                bi.next();
            }
            v
        };
        let a_is_num = a_chunk[0].is_ascii_digit();
        let b_is_num = b_chunk[0].is_ascii_digit();
        let ord = if a_is_num && b_is_num {
            let av: u128 = std::str::from_utf8(&a_chunk)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(u128::MAX);
            let bv: u128 = std::str::from_utf8(&b_chunk)
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(u128::MAX);
            av.cmp(&bv)
        } else if a_is_num != b_is_num {
            if a_is_num { Ordering::Less } else { Ordering::Greater }
        } else {
            a_chunk.cmp(&b_chunk)
        };
        if ord != Ordering::Equal {
            return ord;
        }
        // If `b` ended inside this loop, `a` is longer -> greater.
        if bi.peek().is_none() && ai.peek().is_some() {
            return Ordering::Greater;
        }
        if ai.peek().is_none() && bi.peek().is_some() {
            return Ordering::Less;
        }
        if ai.peek().is_none() && bi.peek().is_none() {
            return Ordering::Equal;
        }
    }
    // One side ran out of chunks first: shorter sorts first.
    match (ai.peek().is_some(), bi.peek().is_some()) {
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => Ordering::Equal,
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then(self.minor.cmp(&other.minor))
            .then(self.patch.cmp(&other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(other.pre.iter()) {
                        let ord = cmp_ident(a, b);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            })
    }
}

/// `current` satisfies `min` when its numeric core is >= `min`'s numeric
/// core (prerelease suffix ignored). Mirrors extension compatibility.
pub fn core_at_least(current: &str, min: &str) -> bool {
    match (Version::parse(current), Version::parse(min)) {
        (Some(c), Some(m)) => c.core() >= m.core(),
        _ => false,
    }
}

/// Strict ordering of two version strings (`None` if either is unparseable).
#[cfg(test)]
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(Version::parse(a)?.cmp(&Version::parse(b)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prerelease_rc_numbers_sort_numerically() {
        let ordered = [
            "0.2.10-beta-rc1",
            "0.2.10-beta-rc2",
            "0.2.10-beta-rc6",
            "0.2.10-beta-rc7",
            "0.2.10-beta-rc9",
            "0.2.10-beta-rc10",
            "0.2.10-beta-rc11",
            "0.2.10",
        ];
        for w in ordered.windows(2) {
            let a = Version::parse(w[0]).unwrap();
            let b = Version::parse(w[1]).unwrap();
            assert!(a < b, "{} must be < {}", w[0], w[1]);
            assert_eq!(compare(w[0], w[1]), Some(Ordering::Less));
            assert_eq!(compare(w[1], w[0]), Some(Ordering::Greater));
        }
    }

    #[test]
    fn semver_prerelease_rules_hold() {
        assert!(Version::parse("1.0.0-alpha").unwrap() < Version::parse("1.0.0-alpha.1").unwrap());
        assert!(Version::parse("1.0.0-alpha.1").unwrap() < Version::parse("1.0.0-alpha.beta").unwrap());
        assert!(Version::parse("1.0.0-alpha.beta").unwrap() < Version::parse("1.0.0-beta").unwrap());
        assert!(Version::parse("1.0.0-beta.2").unwrap() < Version::parse("1.0.0-beta.11").unwrap());
        assert!(Version::parse("1.0.0-beta.11").unwrap() < Version::parse("1.0.0-rc.1").unwrap());
        assert!(Version::parse("1.0.0-rc.1").unwrap() < Version::parse("1.0.0").unwrap());
        // Build metadata is ignored.
        assert_eq!(Version::parse("1.2.3+abc").unwrap(), Version::parse("1.2.3+xyz").unwrap());
        assert_eq!(compare("1.2.3+abc", "1.2.3").unwrap(), Ordering::Equal);
        // Numeric identifiers sort before alphanumeric ones.
        assert!(Version::parse("1.0.0-1").unwrap() < Version::parse("1.0.0-alpha").unwrap());
    }

    #[test]
    fn numeric_core_and_min_app_semantics() {
        assert!(core_at_least("0.2.10-beta-rc6", "0.2.7"));
        assert!(core_at_least("0.2.0-alpha.1", "0.2.0"));
        assert!(!core_at_least("0.2.9", "0.2.10"));
        // Extension compatibility deliberately ignores the prerelease suffix
        // and compares numeric cores only.
        assert!(core_at_least("0.2.10-beta-rc6", "0.2.10-beta-rc7"));
        assert!(!core_at_least("junk", "0.2.0"));
        assert!(compare("0.2.10", "0.2.9") == Some(Ordering::Greater));
        assert!(compare("0.2.10-beta-rc10", "0.2.10-beta-rc6") == Some(Ordering::Greater));
        assert!(Version::parse("0.2.10-beta-rc6").unwrap() < Version::parse("0.2.10-beta-rc7").unwrap());
    }

    #[test]
    fn parse_accepts_tags_and_rejects_garbage() {
        assert_eq!(Version::parse("v0.2.10-beta-rc7").unwrap().core(), (0, 2, 10));
        assert_eq!(Version::parse("0.2").unwrap().core(), (0, 2, 0));
        assert!(Version::parse("").is_none());
        assert!(Version::parse("0.2.10-").is_none());
        assert!(Version::parse("0.2.10-beta..1").is_none());
        assert!(Version::parse("0.2.10-beta rc7").is_none());
        assert!(Version::parse("0.2.10+").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
        assert!(Version::parse("0.2.x").is_none());
    }

    #[test]
    fn long_digit_runs_do_not_overflow() {
        assert!(Version::parse("1.0.0-a999999999999999999999999999999999999999")
            .is_some());
        let huge = Version::parse("1.0.0-a999999999999999999999999999999999999999").unwrap();
        let small = Version::parse("1.0.0-a2").unwrap();
        assert!(small < huge);
    }
}
