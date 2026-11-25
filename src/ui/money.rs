//! Money as drawn (DESIGN.md §6 Money): one formatter for every cost on
//! screen, so a small cost is never shown as `$0.00` and a cost that was
//! not recorded is never shown as a number.

/// The smallest amount drawn with its digits; anything above zero and
/// below it is drawn as [UNDER].
const FLOOR: f64 = 0.0001;

/// A positive amount below [FLOOR].
pub const UNDER: &str = "<$0.0001";

/// A cost that was not recorded (or is not a usable number).
pub const UNKNOWN: &str = "unknown";

/// The rule:
/// - none, not a number, infinite or negative: `unknown`;
/// - exactly zero: `$0.00` (callers decide whether a recorded zero means
///   free; deepsec writes 0 when its agent reported no cost);
/// - from one cent: cents, `$0.75`, `$12.30`;
/// - below one cent: two significant digits without trailing zeros,
///   `$0.0036`, `$0.0017`, `$0.002`;
/// - above zero and below $0.0001: `<$0.0001`.
pub fn usd(amount: Option<f64>) -> String {
    let Some(x) = amount.filter(|x| x.is_finite() && *x >= 0.0) else {
        return UNKNOWN.to_string();
    };
    if x == 0.0 {
        return "$0.00".to_string();
    }
    if x < FLOOR {
        return UNDER.to_string();
    }
    if x < 0.01 {
        // Decimals for two significant digits: 0.0036 -> 4, 0.00012 -> 5.
        let decimals = (-x.log10()).floor() as usize + 2;
        let s = format!("{x:.decimals$}");
        // Rounded up to a cent (0.00996 -> "0.010"): drawn as cents.
        if s.parse::<f64>().is_ok_and(|v| v < 0.01) {
            let s = s.trim_end_matches('0');
            return format!("${s}");
        }
    }
    format!("${x:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // The rule's examples, from the real run of 2026-11-25 (batch costs
    // $0.0036, run totals $0.0017 to $0.0035) and the brief.
    #[test]
    fn examples() {
        assert_eq!(usd(None), "unknown");
        assert_eq!(usd(Some(f64::NAN)), "unknown");
        assert_eq!(usd(Some(-0.5)), "unknown");
        assert_eq!(usd(Some(0.0)), "$0.00");
        assert_eq!(usd(Some(0.0035469100000000003)), "$0.0035");
        assert_eq!(usd(Some(0.0017243249999999999)), "$0.0017");
        assert_eq!(usd(Some(0.0036)), "$0.0036");
        assert_eq!(usd(Some(0.002)), "$0.002");
        assert_eq!(usd(Some(0.00996)), "$0.01");
        assert_eq!(usd(Some(0.00012)), "$0.00012");
        assert_eq!(usd(Some(0.00005)), "<$0.0001");
        assert_eq!(usd(Some(0.75)), "$0.75");
        assert_eq!(usd(Some(6.3)), "$6.30");
    }

    proptest! {
        // A positive amount is never drawn as zero: its digits read back
        // as a positive number within 5 % of it (two significant digits),
        // or it is said to be under the floor.
        #[test]
        fn positive_is_never_zero(x in 1e-12f64..1e6) {
            let s = usd(Some(x));
            if x < FLOOR {
                prop_assert_eq!(s, UNDER);
            } else {
                let v: f64 = s.trim_start_matches('$').parse().unwrap();
                prop_assert!(v > 0.0, "{} -> {}", x, s);
                let tol = if x < 0.01 { 0.05 * x } else { 0.005 + 1e-9 };
                prop_assert!((v - x).abs() <= tol, "{} -> {}", x, s);
            }
        }
    }
}
