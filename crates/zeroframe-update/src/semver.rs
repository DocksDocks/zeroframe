use std::fmt;

/// Strict stable semantic version (`MAJOR.MINOR.PATCH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// Creates a new `SemVer`.
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Strictly parses `vMAJOR.MINOR.PATCH` or `MAJOR.MINOR.PATCH`.
    ///
    /// Rejects prerelease suffixes (`-...`), build metadata (`+...`), leading zeros
    /// (such as `01.2.3`), missing or extra components, whitespace, non-ASCII digits,
    /// uppercase `V`, and `u64` overflow.
    pub fn parse(raw: &str) -> Option<Self> {
        let core = raw.strip_prefix('v').unwrap_or(raw);
        if core.is_empty() {
            return None;
        }

        let mut parts = core.split('.');
        let major = parse_strict_component(parts.next()?)?;
        let minor = parse_strict_component(parts.next()?)?;
        let patch = parse_strict_component(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }

        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Strictly parses `vMAJOR.MINOR.PATCH` or `MAJOR.MINOR.PATCH`.
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    SemVer::parse(raw)
}

fn parse_strict_component(part: &str) -> Option<u64> {
    if part.is_empty() {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::{SemVer, parse_semver};

    #[test]
    fn parses_valid_versions_with_and_without_v_prefix() {
        assert_eq!(parse_semver("0.0.0"), Some(SemVer::new(0, 0, 0)));
        assert_eq!(parse_semver("0.1.0"), Some(SemVer::new(0, 1, 0)));
        assert_eq!(parse_semver("v1.2.3"), Some(SemVer::new(1, 2, 3)));
        assert_eq!(parse_semver("10.20.30"), Some(SemVer::new(10, 20, 30)));
        assert_eq!(
            parse_semver("v18446744073709551615.0.1"),
            Some(SemVer::new(u64::MAX, 0, 1))
        );
        assert_eq!(SemVer::new(1, 2, 3).to_string(), "1.2.3");
    }

    #[test]
    fn rejects_invalid_versions() {
        let invalid = [
            "",
            "v",
            "1",
            "1.2",
            "v1.2",
            "1.2.3.4",
            "v1.2.3-alpha",
            "1.2.3-rc.1",
            "1.2.3+build.1",
            "v1.2.3+20260101",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "00.0.0",
            "V1.2.3",
            "vv1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "1.2.a",
            "+1.2.3",
            "-1.2.3",
            "1..3",
            "1.2.",
            ".1.2",
            "18446744073709551616.0.0",
            "0.18446744073709551616.0",
            "0.0.18446744073709551616",
        ];

        for raw in invalid {
            assert_eq!(
                parse_semver(raw),
                None,
                "expected `{raw}` to be rejected as invalid SemVer"
            );
        }
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(parse_semver("0.1.0").unwrap() < parse_semver("0.1.1").unwrap());
        assert!(parse_semver("0.1.9").unwrap() < parse_semver("0.1.10").unwrap());
        assert!(parse_semver("0.2.0").unwrap() < parse_semver("0.10.0").unwrap());
        assert!(parse_semver("0.99.99").unwrap() < parse_semver("1.0.0").unwrap());
        assert_eq!(parse_semver("v2.3.4"), parse_semver("2.3.4"));
    }
}
