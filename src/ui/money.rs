//! Money as drawn (DESIGN.md §6 Money): one formatter for every cost on
//! screen, so a small cost is never shown as `$0.00` and a cost that was
//! not recorded is never shown as a number.

/// The smallest amount drawn with its digits; anything above zero and
/// below it is drawn as [UNDER].
const FLOOR: f64 = 0.0001;

/// From this amount on, cents; below it, two significant digits.
const CENTS_FROM: f64 = 0.10;

/// A positive amount below [FLOOR].
pub const UNDER: &str = "<$0.0001";

/// A cost that was not recorded (or is not a usable number).
pub const UNKNOWN: &str = "unknown";

/// A recorded cost of exactly zero. deepsec records 0 when the model
/// reports no price (cli.mjs 70411-70415, 72900), so a zero does not say
/// the run was free.
pub const NONE_REPORTED: &str = "no cost reported";

/// [NONE_REPORTED] in a table column.
pub const NONE_REPORTED_SHORT: &str = "unreported";

/// The rule:
/// - none, not a number, infinite or negative: `unknown`;
/// - exactly zero: `no cost reported` ([NONE_REPORTED]), never `$0.00`;
/// - from ten cents: cents, `$0.75`, `$12.30`;
/// - below ten cents: two significant digits without trailing zeros,
///   `$0.0036`, `$0.0017`, `$0.002`, `$0.014`, `$0.075`, `$0.05`
///   (final gate D10: a run total of $0.0144 drawn as `$0.01` hid a
///   third of it; two digits keep every amount within 5 %);
/// - above zero and below $0.0001: `<$0.0001`.
pub fn usd(amount: Option<f64>) -> String {
    let Some(x) = amount.filter(|x| x.is_finite() && *x >= 0.0) else {
        return UNKNOWN.to_string();
    };
    if x == 0.0 {
        return NONE_REPORTED.to_string();
    }
    if x < FLOOR {
        return UNDER.to_string();
    }
    if x < CENTS_FROM {
        // Decimals for two significant digits: 0.0036 -> 4, 0.00012 -> 5,
        // 0.0144 -> 3.
        let decimals = (-x.log10()).floor() as usize + 2;
        let s = format!("{x:.decimals$}");
        // Rounded up to ten cents (0.0996 -> "0.100"): drawn as cents.
        if s.parse::<f64>().is_ok_and(|v| v < CENTS_FROM) {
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
        assert_eq!(usd(Some(0.0)), "no cost reported");
        assert_eq!(usd(Some(0.0035469100000000003)), "$0.0035");
        assert_eq!(usd(Some(0.0017243249999999999)), "$0.0017");
        assert_eq!(usd(Some(0.0036)), "$0.0036");
        assert_eq!(usd(Some(0.002)), "$0.002");
        assert_eq!(usd(Some(0.00996)), "$0.01");
        assert_eq!(usd(Some(0.00012)), "$0.00012");
        assert_eq!(usd(Some(0.00005)), "<$0.0001");
        assert_eq!(usd(Some(0.75)), "$0.75");
        // D10 (final gate): between one and ten cents two significant
        // digits too, so a total of $0.0144 is not drawn as $0.01.
        assert_eq!(usd(Some(0.0144)), "$0.014");
        assert_eq!(usd(Some(0.075)), "$0.075");
        assert_eq!(usd(Some(0.05)), "$0.05");
        assert_eq!(usd(Some(0.0996)), "$0.10");
        assert_eq!(usd(Some(0.1)), "$0.10");
        assert_eq!(usd(Some(6.3)), "$6.30");
    }

    /// Positive amounts across the magnitudes the formatter exists for
    /// (a uniform draw from 1e-12..1e6 almost never
    /// reached a sub-cent amount): a log scale from 1e-7 to 1e4, plus
    /// amounts just around one cent and around the smallest shown amount.
    fn amount() -> impl Strategy<Value = f64> {
        let near = |b: f64| (-1e-3f64..1e-3).prop_map(move |d| b * (1.0 + d));
        prop_oneof![
            4 => (-7.0f64..4.0).prop_map(|e| 10f64.powf(e)),
            1 => near(0.01),
            1 => near(0.1),
            1 => near(0.0996),
            1 => near(0.00995),
            1 => near(FLOOR),
            1 => near(0.0001),
        ]
    }

    /// A drawn amount as an ordered value: under the floor ranks below
    /// every amount drawn with digits.
    fn read_back(s: &str) -> (u8, f64) {
        if s == UNDER {
            return (0, 0.0);
        }
        let v: f64 = s
            .strip_prefix('$')
            .and_then(|d| d.parse().ok())
            .unwrap_or_else(|| panic!("not an amount: {s}"));
        (1, v)
    }

    proptest! {
        // A positive amount is never drawn as zero (nor as no cost): its
        // digits read back as a positive number within 5 % of it (two
        // significant digits) or half a cent, or it is said to be under
        // the floor.
        #[test]
        fn positive_is_never_zero(x in amount()) {
            let s = usd(Some(x));
            prop_assert!(s != NONE_REPORTED, "{} -> {}", x, s);
            if x < FLOOR {
                prop_assert_eq!(s, UNDER);
            } else {
                let (_, v) = read_back(&s);
                prop_assert!(v > 0.0, "{} -> {}", x, s);
                let tol = if x < 0.1 { 0.05 * x } else { 0.005 + 1e-9 };
                prop_assert!((v - x).abs() <= tol, "{} -> {}", x, s);
            }
        }

        // A larger amount is never drawn as a smaller one, also across
        // the floor and the cent.
        #[test]
        fn drawing_keeps_the_order(a in amount(), b in amount()) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let (sl, sh) = (usd(Some(lo)), usd(Some(hi)));
            prop_assert!(read_back(&sl) <= read_back(&sh), "{} -> {}, {} -> {}", lo, sl, hi, sh);
        }
    }
}
