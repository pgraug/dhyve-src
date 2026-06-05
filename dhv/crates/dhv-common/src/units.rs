/// Parse a branch-count string into a plain `u64`.
///
/// Accepted formats:
/// - Plain integer: `"500000000"`
/// - `M` / `m` suffix (millions): `"500M"` → 500_000_000
/// - `B` / `b` suffix (billions): `"2B"` → 2_000_000_000
///
/// Returns an error if the string is empty, the numeric part cannot be parsed,
/// or the resulting value would overflow a `u64`.
pub fn parse_branch_count(s: &str) -> anyhow::Result<u64> {
    let s = s.trim();
    if s.is_empty() {
        anyhow::bail!("branch count must not be empty");
    }

    let (digits, multiplier) = match s.as_bytes().last() {
        Some(b'M') | Some(b'm') => (&s[..s.len() - 1], 1_000_000u64),
        Some(b'B') | Some(b'b') => (&s[..s.len() - 1], 1_000_000_000u64),
        _ => (s, 1u64),
    };

    let n: u64 = digits
        .trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid branch count {:?}: expected a number", s))?;

    n.checked_mul(multiplier)
        .ok_or_else(|| anyhow::anyhow!("branch count {:?} overflows u64", s))
}

/// Parse a deterministic seed string into a plain `u64`.
///
/// Accepted formats:
/// - Plain decimal integer: `"42"`
/// - Hex integer with `0x`/`0X` prefix: `"0x2a"`
pub fn parse_seed(s: &str) -> anyhow::Result<u64> {
    let s = s.trim();
    if s.is_empty() {
        anyhow::bail!("seed must not be empty");
    }

    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if hex.is_empty() {
            anyhow::bail!("invalid seed {:?}: expected hex digits after 0x", s);
        }
        return u64::from_str_radix(hex, 16)
            .map_err(|_| anyhow::anyhow!("invalid seed {:?}: expected a u64", s));
    }

    s.parse()
        .map_err(|_| anyhow::anyhow!("invalid seed {:?}: expected a u64", s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_integer() {
        assert_eq!(parse_branch_count("500000000").unwrap(), 500_000_000);
    }

    #[test]
    fn millions_uppercase() {
        assert_eq!(parse_branch_count("500M").unwrap(), 500_000_000);
    }

    #[test]
    fn millions_lowercase() {
        assert_eq!(parse_branch_count("500m").unwrap(), 500_000_000);
    }

    #[test]
    fn billions_uppercase() {
        assert_eq!(parse_branch_count("2B").unwrap(), 2_000_000_000);
    }

    #[test]
    fn billions_lowercase() {
        assert_eq!(parse_branch_count("2b").unwrap(), 2_000_000_000);
    }

    #[test]
    fn invalid() {
        assert!(parse_branch_count("abc").is_err());
        assert!(parse_branch_count("").is_err());
        assert!(parse_branch_count("M").is_err());
    }

    #[test]
    fn seed_decimal() {
        assert_eq!(parse_seed("42").unwrap(), 42);
    }

    #[test]
    fn seed_hex_lowercase() {
        assert_eq!(parse_seed("0x2a").unwrap(), 42);
    }

    #[test]
    fn seed_hex_uppercase() {
        assert_eq!(parse_seed("0X2A").unwrap(), 42);
    }

    #[test]
    fn seed_invalid() {
        assert!(parse_seed("").is_err());
        assert!(parse_seed("0x").is_err());
        assert!(parse_seed("xyz").is_err());
    }
}
