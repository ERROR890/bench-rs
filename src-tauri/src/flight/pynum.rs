//! Numbers as the Python runner of VIrage 0.1.0+dora.2 wrote and added them, so that a flight gives the same files and
//! the same averages here.

/// A float in the shortest text that reads back the same, with an exponent only below 1e-4 and from 1e16 on.
pub(super) fn text(value: f64) -> String {
    let size = value.abs();
    if value.is_finite() && size != 0.0 && !(1e-4..1e16).contains(&size) {
        let short = format!("{value:e}");
        let (digits, exponent) = short.split_once('e').unwrap_or((&short, "0"));
        let (sign, exponent) = match exponent.strip_prefix('-') { Some(rest) => ('-', rest), None => ('+', exponent) };
        return format!("{digits}e{sign}{exponent:0>2}");
    }
    format!("{value:?}")
}

/// A sum that carries its rounding error along (Neumaier).
pub(super) fn sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let (mut total, mut lost) = (0.0f64, 0.0f64);
    for value in values {
        let next = total + value;
        lost += if total.abs() >= value.abs() { (total - next) + value } else { (value - next) + total };
        total = next;
    }
    if lost.is_finite() { total + lost } else { total }
}

/// To three decimals.
pub(super) fn round3(value: f64) -> f64 { format!("{value:.3}").parse().unwrap_or(value) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_are_written_as_python_writes_them() {
        for (value, written) in [(0.0, "0.0"), (5.0, "5.0"), (-6322.322, "-6322.322"), (0.0001, "0.0001"), (0.00005, "5e-05"), (1.25e-7, "1.25e-07"),
            (1e15, "1000000000000000.0"), (1e16, "1e+16"), (16.666700000000002, "16.666700000000002")] {
            assert_eq!(text(value), written);
        }
    }

    #[test]
    fn a_sum_keeps_what_plain_addition_loses() {
        assert_eq!(sum([0.1; 10]), 1.0);
        assert_eq!(sum([1e16, 1.0, -1e16]), 1.0);
        assert_eq!(sum([]), 0.0);
        assert_eq!((round3(1.23456), round3(2.0)), (1.235, 2.0));
    }
}
