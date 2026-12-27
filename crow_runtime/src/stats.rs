//! The special functions pie's statistics stand on (through `use sys`), validated kernels
//! the module written in Crow (src/modules/stats.co) calls through the sys
//! layer: the regularized incomplete beta and gamma functions, which the
//! t, F and chi-square distributions are written over, and log-gamma. The
//! statistics themselves — the median, the moments, the tests — are
//! formulas in Crow (design rule 20).

/// Past this a sum or a fraction needs too many terms (tens of thousands,
/// as the square root of the parameter), and the normal curve with one
/// correction is right to its last digits.
const LARGE: f64 = 1e7;

/// The most terms a fraction is given: more than any below [`LARGE`] needs.
const TERMS: usize = 100_000;

const HALF_LN_TAU: f64 = 0.918_938_533_204_672_8;

/// `sys.betainc[x, a, b]`: the regularized incomplete beta function
/// I_x(a, b); 0 at or below 0, 1 at or above 1, NaN of a parameter that is
/// not above 0.
pub fn betainc(x: f64, a: f64, b: f64) -> f64 {
    let r = a + b;
    if x.is_nan() || !(a > 0.0 && b > 0.0 && r.is_finite()) {
        return f64::NAN;
    }
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let y = 1.0 - x;
    // how far x lies below the mean a/r, times r
    let below = if a <= b { a - r * x } else { r * y - b };
    if a.min(b) > LARGE {
        return beta_near_normal(a, b, below);
    }
    // the fraction settles soonest below the mean; above it the other tail's
    if below >= x - y { beta_fraction(x, y, a, b, below) } else { 1.0 - beta_fraction(y, x, b, a, -below) }
}

/// `sys.gammainc[a, x]`: the lower regularized incomplete gamma function
/// P(a, x) = γ(a, x) / Γ(a), by a series for small x and a continued
/// fraction for large; 0 at or below 0, NaN of a parameter below 0.
pub fn gammainc(a: f64, x: f64) -> f64 {
    if a.is_nan() || x.is_nan() || a < 0.0 {
        return f64::NAN;
    }
    if x <= 0.0 {
        return 0.0;
    }
    if a == 0.0 || x == f64::INFINITY {
        return 1.0;
    }
    if a == f64::INFINITY {
        return 0.0;
    }
    let off = (x - a) / a;
    if a > LARGE {
        return gamma_near_normal(a, off);
    }
    // (so far above a that their quotient is no float: all of it is below)
    if (x / a).is_infinite() {
        return 1.0;
    }
    // x^a e^-x / Γ(a + 1), from how far x is from a: the logarithms of its
    // parts are large and cancel
    let front = (-stirling(a) - a * log_gap(off, x / a)).exp() / (std::f64::consts::TAU * a).sqrt();
    if x < a + 1.0 { front * gamma_series(a, x) } else { 1.0 - front * a * gamma_fraction(a, x) }
}

/// `sys.lgamma[x]`: the natural log of the gamma function, by Lanczos.
pub fn lgamma(x: f64) -> f64 {
    ln_gamma(x)
}

/// ln Γ(z + 1) less Stirling's ½ ln 2π + (z + ½) ln z - z: a small number
/// where z is large, whose parts would lose its digits.
fn stirling(z: f64) -> f64 {
    if z < 16.0 {
        return libm::lgamma(z + 1.0) - (z + 0.5) * z.ln() + z - HALF_LN_TAU;
    }
    let q = 1.0 / (z * z);
    (1.0 / 12.0 - q * (1.0 / 360.0 - q * (1.0 / 1260.0 - q * (1.0 / 1680.0 - q / 1188.0)))) / z
}

/// (t - ln(1 + t) - t²/2) / t³, near 0 its series -1/3 + t/4 - t²/5 + ….
fn log_tail(t: f64) -> f64 {
    if t.abs() < 0.1 {
        return (3..23).rev().fold(0.0, |sum, k| if k % 2 == 0 { 1.0 / f64::from(k) } else { -1.0 / f64::from(k) } + t * sum);
    }
    (t - t.ln_1p() - t * t / 2.0) / (t * t * t)
}

/// t - ln(1 + t), given 1 + t as well: near -1 the sum has lost it, and of
/// an infinite one the difference is a NaN.
fn log_gap(t: f64, one_and_t: f64) -> f64 {
    if t.abs() < 0.1 {
        t * t * (0.5 + t * log_tail(t))
    } else if one_and_t.is_infinite() {
        one_and_t
    } else {
        t - one_and_t.ln()
    }
}

/// I_x(a, b) by DiDonato and Morris's continued fraction (TOMS 708), for x
/// at or below the mean: `below` is how far, times a + b, and y is 1 - x.
fn beta_fraction(x: f64, y: f64, a: f64, b: f64, below: f64) -> f64 {
    let r = a + b;
    let front = (stirling(r) - stirling(a) - stirling(b) - a * log_gap(-below / a, r * x / a) - b * log_gap(below / b, r * y / b)).exp()
        * (a / r * b / std::f64::consts::TAU).sqrt();
    let (c, c0, c1) = (1.0 + below, b / a, 1.0 + 1.0 / a);
    let (mut p, mut s) = (1.0, a + 1.0);
    // the convergents' last two numerators and denominators
    let (mut n0, mut d0, mut n1, mut d1) = (0.0, 1.0, 1.0, c / c1);
    let mut f = c1 / c;
    for n in 1..=TERMS {
        let n = n as f64;
        let (t, w, e) = (n / a, n * (b - n) * x, a / s);
        let alpha = p * (p + c0) * e * e * (w * x);
        let e = (1.0 + t) / (c1 + t + t);
        let beta = n + w / s + e * (c + n * (1.0 + y));
        p = 1.0 + t;
        s += 2.0;
        (n0, n1) = (n1, alpha * n0 + beta * n1);
        (d0, d1) = (d1, alpha * d0 + beta * d1);
        let last = f;
        f = n1 / d1;
        if (f - last).abs() <= 1e-15 * f {
            break;
        }
        // (scaled as they grow)
        n0 /= d1;
        d0 /= d1;
        n1 = f;
        d1 = 1.0;
    }
    front * f
}

/// I_x(a, b) of two large parameters: the normal curve at a distance from
/// the mean that makes its exponent the beta's, and its first correction.
fn beta_near_normal(a: f64, b: f64, below: f64) -> f64 {
    let r = a + b;
    let (off, u, v) = (-below / r, -below / a, below / b);
    if u.abs() > 0.1 || v.abs() > 0.1 {
        // (hundreds of deviations away)
        return if off < 0.0 { 0.0 } else { 1.0 };
    }
    let (p, q) = (a / r, b / r);
    let g = 2.0 * (log_tail(u) * q / p - log_tail(v) * p / q);
    let w = (1.0 + off * g).sqrt();
    let at = off / (p * q).sqrt() * w;
    let correction = (p * q).sqrt() * g / (w * (1.0 + w));
    0.5 * libm::erfc(-at * (r / 2.0).sqrt()) - (-r * at * at / 2.0).exp() / (std::f64::consts::TAU * r).sqrt() * correction
}

/// P(a, x) of a large a, `off` how far x is from it as a part of it: the
/// normal curve as the beta's, and its first correction.
fn gamma_near_normal(a: f64, off: f64) -> f64 {
    if off.abs() > 0.1 {
        return if off < 0.0 { 0.0 } else { 1.0 };
    }
    let g = 2.0 * log_tail(off);
    let w = (1.0 + off * g).sqrt();
    let at = off * w;
    let correction = g / (w * (1.0 + w));
    0.5 * libm::erfc(-at * (a / 2.0).sqrt()) - (-a * at * at / 2.0).exp() / (std::f64::consts::TAU * a).sqrt() * correction
}

/// The lower incomplete gamma's series, 1 + x/(a+1) + x²/((a+1)(a+2)) + …,
/// for x below a + 1: its terms fall.
fn gamma_series(a: f64, x: f64) -> f64 {
    let (mut sum, mut term, mut n) = (1.0, 1.0, 0.0);
    while term > sum * 1e-17 {
        n += 1.0;
        term *= x / (a + n);
        sum += term;
    }
    sum
}

/// The upper incomplete gamma's continued fraction (Lentz's method), for x
/// at or past a + 1.
fn gamma_fraction(a: f64, x: f64) -> f64 {
    let held = |d: f64| if d.abs() < 1e-300 { 1e-300 } else { d };
    let mut b = x + 1.0 - a;
    let mut c = 1e300;
    let mut d = 1.0 / b;
    let mut h = d;
    for n in 1..=TERMS {
        let n = n as f64;
        let an = -n * (n - a);
        b += 2.0;
        d = 1.0 / held(an * d + b);
        c = held(b + an / c);
        let step = d * c;
        h *= step;
        if (step - 1.0).abs() < 1e-15 {
            break;
        }
    }
    h
}

/// Log-gamma function using Stirling's approximation (Lanczos).
fn ln_gamma(x: f64) -> f64 {
    // Lanczos approximation coefficients (g=7)
    let coeffs = [
        0.99999999999980993,
        676.5203681218851,
        -1259.1392167224028,
        771.32342877765313,
        -176.61502916214059,
        12.507343278686905,
        -0.13857109526572012,
        9.9843695780195716e-6,
        1.5056327351493116e-7,
    ];
    if x < 0.5 {
        let s = std::f64::consts::PI / (std::f64::consts::PI * x).sin();
        return s.ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let mut a = coeffs[0];
    let t = x + 7.5;
    for (i, &c) in coeffs.iter().enumerate().skip(1) {
        a += c / (x + i as f64);
    }
    0.5 * (2.0 * std::f64::consts::PI).ln() + (t.ln() * (x + 0.5)) - t + a.ln()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Held to mpmath at large parameters, where two hundred terms had not
    /// been enough, and at tiny arguments.
    #[test]
    fn the_incomplete_functions_hold_at_every_size() {
        for (a, x, want) in [
            (5e3, 5e3, 0.5018806340338173),
            (5e3, 5010.0, 0.5580552789463424),
            (5e4, 50100.0, 0.6730699893761954),
            (5e5, 5e5, 0.5001880631966055),
            (5e5, 498000.0, 0.0023148054846039395),
            (2e7, 20009000.0, 0.9779023579187044),
            (1e9, 999950000.0, 0.05692134171916056),
            (1e12, 1000001000000.0, 0.8413447460685832),
            (30.0, 12.0, 8.870138799144693e-6),
            (0.001, 1e-30, 0.933792377658673),
        ] {
            let got = gammainc(a, x);
            assert!((got / want - 1.0).abs() < 1e-12, "P({a}, {x}) is {got}, not {want}");
        }
        for (x, a, b, want) in [
            (0.5, 5e7, 5e7, 0.5),
            (0.5, 5e5, 5e5, 0.5),
            (0.499, 5e4, 5e4, 0.26354493829704145),
            (0.4999, 5e6, 5e6, 0.26354463153144103),
            (0.49995, 5e7, 5e7, 0.1586552539314837),
            (0.001, 1e3, 1e6, 0.5168114550311734),
            // (one parameter very large and the other small, a t-distribution's)
            (0.99999996158541, 5e7, 0.5, 0.04999999316452194),
            (0.99999995, 1e7, 0.5, 0.3173105077216352),
            (0.9999994, 2e7, 0.5, 9.633535559133599e-7),
            (0.999999999, 5e8, 0.5, 0.31731051470631365),
            (0.9999999996, 5e9, 0.5, 0.04550025494569685),
            (0.9999999999999921, 5e14, 0.5, 0.004991312677371609),
            (0.96, 50.0, 0.5, 0.0438608842601703),
            (1e-20, 0.001, 1.0, 0.9549925860214359),
        ] {
            let got = betainc(x, a, b);
            assert!((got / want - 1.0).abs() < 1e-12, "I_{x}({a}, {b}) is {got}, not {want}");
        }
    }

    /// Where rounding puts both tails past the threshold the beta had
    /// swapped them for ever, and the process ended (its stack overflowed).
    #[test]
    fn the_beta_swaps_its_tails_once() {
        assert!((betainc(0.46571585254108694, 7939.819317446534, 9108.962342913566) - 0.5005599995905716).abs() < 1e-12);
        assert!((betainc(0.6509896571229287, 10075020333236024.0, 5401447261906615.0) - 0.499999992283255).abs() < 1e-8);
    }

    #[test]
    fn the_incomplete_functions_at_their_edges() {
        assert_eq!((gammainc(0.0, 0.5), gammainc(2.0, f64::INFINITY), gammainc(f64::INFINITY, 2.0), gammainc(0.0, 0.0)), (1.0, 1.0, 0.0, 0.0));
        assert_eq!((gammainc(1e9, 1.0), gammainc(1e9, 1e12), betainc(0.4, 1e9, 1e9), betainc(0.6, 1e9, 1e9)), (0.0, 1.0, 0.0, 1.0));
        // (a quotient past the largest float had made each a NaN)
        assert_eq!((gammainc(0.5, 1e308), gammainc(1e-10, 1e300), gammainc(1e-320, 1e-10), betainc(0.5, 1e-310, 1.0)), (1.0, 1.0, 1.0, 1.0));
        assert!(betainc(0.5, 1.0, 1e-310) < 1e-300);
        for none in [gammainc(-1.0, 2.0), gammainc(f64::NAN, 2.0), gammainc(2.0, f64::NAN), betainc(0.5, 0.0, 1.0), betainc(0.5, 1.0, -1.0), betainc(f64::NAN, 1.0, 1.0), betainc(0.5, f64::INFINITY, 1.0)] {
            assert!(none.is_nan(), "{none}");
        }
    }

    /// The kernels at known values: I_x(1, 1) = x, P(1, x) = 1 - e^-x,
    /// ln Γ(5) = ln 24, and the symmetry I_x(a, b) = 1 - I_{1-x}(b, a)
    #[test]
    fn the_special_functions_at_known_values() {
        assert!((betainc(0.3, 1.0, 1.0) - 0.3).abs() < 1e-12);
        assert!((betainc(0.5, 2.0, 2.0) - 0.5).abs() < 1e-12);
        assert!((betainc(0.2, 2.0, 3.0) - (1.0 - betainc(0.8, 3.0, 2.0))).abs() < 1e-12);
        assert_eq!((betainc(0.0, 2.0, 3.0), betainc(1.0, 2.0, 3.0)), (0.0, 1.0));
        assert!((gammainc(1.0, 2.0) - (1.0 - (-2.0f64).exp())).abs() < 1e-12);
        assert!((gammainc(2.5, 0.5) - 0.037_434_2).abs() < 1e-6);
        assert_eq!(gammainc(2.0, 0.0), 0.0);
        assert!((lgamma(5.0) - 24.0f64.ln()).abs() < 1e-10);
        assert!((lgamma(0.5) - std::f64::consts::PI.sqrt().ln()).abs() < 1e-10);
    }

    #[test]
    fn the_special_functions_far_out() {
        let near = |got: f64, want: f64| assert!((got - want).abs() <= 1e-9 * want.abs().max(1e-3), "{} for {}", got, want);
        near(betainc(0.14576790132117723, 1.5, 13.650552195243817), 0.7765581121186133);
        near(betainc(0.5, 500000.0, 500000.0), 0.5);
        near(betainc(0.5005, 500000.0, 500000.0), 0.8413447460685466);
        near(betainc(0.3, 2.5, 10000.0), 1.0);
        near(betainc(0.999, 20000.0, 10.0), 0.004953387753247335);
        near(betainc(1e-05, 0.5, 200000.0), 0.9545001410371137);
        near(betainc(0.25, 3000.0, 9000.0), 0.5014017586737652);
        near(gammainc(5000.0, 5000.0), 0.5018806340338173);
        near(gammainc(50000.0, 50000.0), 0.5005947081047933);
        near(gammainc(50000.0, 50200.0), 0.814533642938086);
        near(gammainc(50000.0, 49800.0), 0.18562581119914362);
        near(gammainc(1000000.0, 1000000.0), 0.5001329807608725);
        near(gammainc(200.0, 260.0), 0.999952499875557);
        near(gammainc(0.5, 40.0), 1.0);
        assert!(gammainc(f64::NAN, 1.0).is_nan() && gammainc(1.0, f64::NAN).is_nan());
        assert!(betainc(f64::NAN, 1.0, 1.0).is_nan() && betainc(0.5, f64::NAN, 1.0).is_nan() && betainc(0.5, 1.0, f64::NAN).is_nan());
        assert_eq!((gammainc(f64::INFINITY, 1.0), gammainc(1.0, f64::INFINITY)), (0.0, 1.0));
    }
}
