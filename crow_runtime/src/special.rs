//! Special mathematical functions and complex number operations for CrowTensor.

use crate::int::{IBig, Int};
use crate::tensor::CrowTensor;

// ── Scalar special functions ───────────────────────────────────────────

/// The gamma function, libm's: a Lanczos approximation of 15 digits had
/// served, and `factorial` of a whole number missed by a few units in the
/// last place (`factorial[[3.0]]` was 6.000000000000007 — crow check
/// --self's reference, held to Python's `math.gamma`).
fn gamma_scalar(x: f64) -> f64 {
    libm::tgamma(x)
}

fn lgamma_scalar(x: f64) -> f64 {
    libm::lgamma(x)
}

/// x! of a whole number up to 22, exactly: every one is a float (22! is
/// 2^19 times an odd number below 2^53); past them, and of any other
/// number, Γ(x + 1).
fn factorial_scalar(x: f64) -> f64 {
    if x.fract() == 0.0 && (0.0..=22.0).contains(&x) {
        return (1..=x as u128).product::<u128>() as f64;
    }
    gamma_scalar(x + 1.0)
}

/// The error function, to the last bit (libm's; an approximation good
/// to 1.5e-7 had served, and `gelu`, written over `erf` in Crow, showed it).
pub fn erf_scalar(x: f64) -> f64 {
    libm::erf(x)
}

/// Bessel function of the first kind J_n(x), libm's: fifty terms of its
/// series had been summed, which grow to e^x before they shrink, so past
/// x = 30 no digit was right.
fn bessel_scalar(x: f64, n: i64) -> f64 {
    let order = n.unsigned_abs() as f64;
    // |J_n(x)| is at most |x/2|^n / n!: where that is below the smallest
    // float the answer is 0, and no recurrence walks down from the order
    if order > 0.0 && order * (x.abs() / 2.0).ln() - lgamma_scalar(order + 1.0) < -746.0 {
        return 0.0;
    }
    let j = i32::try_from(n.unsigned_abs()).map_or(f64::NAN, |k| libm::jn(k, x));
    if n < 0 && n % 2 != 0 { -j } else { j }
}

/// n choose k: of whole numbers, their quotient of products worked out
/// exactly and rounded once; between them the gamma function's, or for a
/// whole k the product as it stands (the difference of the logarithms of
/// large numbers keeps few digits); 0 where k lies outside 0 to n.
fn choose_scalar(n: f64, k: f64) -> f64 {
    if n.is_nan() || k.is_nan() {
        return f64::NAN;
    }
    if k < 0.0 || k > n {
        return 0.0;
    }
    let whole = |x: f64| if x.fract() == 0.0 { Int::of_float(x).ok().map(|n| n.big()) } else { None };
    if n.fract() != 0.0 && k.fract() == 0.0 && k < 515.0 {
        return (1..=k as u32).fold(1.0, |c, i| c * ((n - k + f64::from(i)) / f64::from(i)));
    }
    let (Some(top), Some(k)) = (whole(n), whole(k)) else {
        return (lgamma_scalar(n + 1.0) - lgamma_scalar(k + 1.0) - lgamma_scalar(n - k + 1.0)).exp();
    };
    let rest = &top - &k;
    let k = k.min(rest.clone());
    // (the smallest of k's answers, 2k choose k, passes every float at 515)
    let Ok(k) = u32::try_from(&k).map_err(|_| ()).and_then(|k| if k < 515 { Ok(k) } else { Err(()) }) else {
        return f64::INFINITY;
    };
    let base = top - IBig::from(k);
    let mut answer = IBig::from(1u8);
    for i in 1..=k {
        answer = answer * (&base + IBig::from(i)) / IBig::from(i);
    }
    Int::of_big(answer).to_f64()
}

// ── CrowTensor methods ─────────────────────────────────────────────────

impl CrowTensor {
    /// Element-wise gamma function.
    pub fn gamma(&self) -> CrowTensor {
        self.map(gamma_scalar)
    }

    /// Element-wise error function (on the GPU where the tensor lies
    /// there: a GELU's).
    pub fn erf(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(crate::gpu::Op::Erf, erf_scalar)
    }

    /// Bessel function J_n(x) element-wise. `n` is the integer order.
    pub fn bessel(&self, n: i64) -> CrowTensor {
        self.map(|x| bessel_scalar(x, n))
    }

    /// Element-wise factorial. Computes Γ(x+1) for each element.
    pub fn factorial(&self) -> CrowTensor {
        self.map(factorial_scalar)
    }

    /// Element-wise binomial coefficient C(n, k) = n! / (k! * (n-k)!).
    pub fn choose(&self, k: &CrowTensor) -> CrowTensor {
        self.zip_with(k, choose_scalar)
    }

    // ── Complex number operations ──────────────────────────────────────
    // Complex numbers are represented as [real_tensor, imag_tensor] pairs.

    /// Create a complex tensor from real and imaginary scalar values.
    /// Returns (real_tensor, imag_tensor).
    pub fn complex(re: f64, im: f64) -> (CrowTensor, CrowTensor) {
        (
            CrowTensor::from_vec(vec![re], vec![1]),
            CrowTensor::from_vec(vec![im], vec![1]),
        )
    }

    /// Magnitude (absolute value) of a complex tensor: sqrt(re² + im²),
    /// neither squared where the square passes what a float holds.
    pub fn magnitude(re: &CrowTensor, im: &CrowTensor) -> CrowTensor {
        re.zip_with(im, f64::hypot)
    }

    /// Phase (angle) of a complex tensor: atan2(im, re).
    pub fn phase(re: &CrowTensor, im: &CrowTensor) -> CrowTensor {
        im.zip_with(re, |i: f64, r: f64| i.atan2(r))
    }

    /// Complex conjugate: (re, -im).
    pub fn conjugate(re: &CrowTensor, im: &CrowTensor) -> (CrowTensor, CrowTensor) {
        (re.clone(), im.map(|x| -x))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn test_gamma_integers() {
        // Γ(n) = (n-1)! for positive integers
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0], vec![5]);
        let g = t.gamma();
        let v = g.to_vec();
        assert!((v[0] - 1.0).abs() < 1e-10, "Γ(1) = 1"); // 0!
        assert!((v[1] - 1.0).abs() < 1e-10, "Γ(2) = 1"); // 1!
        assert!((v[2] - 2.0).abs() < 1e-10, "Γ(3) = 2"); // 2!
        assert!((v[3] - 6.0).abs() < 1e-10, "Γ(4) = 6"); // 3!
        assert!((v[4] - 24.0).abs() < 1e-10, "Γ(5) = 24"); // 4!
    }

    #[test]
    fn test_gamma_half() {
        // Γ(0.5) = √π
        let t = CrowTensor::from_vec(vec![0.5], vec![1]);
        let g = t.gamma();
        assert!((g.to_vec()[0] - PI.sqrt()).abs() < 1e-10, "Γ(0.5) = √π");
    }

    #[test]
    fn test_erf_values() {
        let t = CrowTensor::from_vec(vec![0.0, 1.0, -1.0, 2.0], vec![4]);
        let e = t.erf();
        let v = e.to_vec();
        assert!((v[0]).abs() < 1e-6, "erf(0) = 0");
        assert!((v[1] - 0.8427007929).abs() < 1e-5, "erf(1) ≈ 0.8427");
        assert!((v[2] + 0.8427007929).abs() < 1e-5, "erf(-1) ≈ -0.8427");
        assert!((v[3] - 0.9953222650).abs() < 1e-5, "erf(2) ≈ 0.9953");
    }

    #[test]
    fn test_bessel_j0() {
        // J_0(0) = 1
        let t = CrowTensor::from_vec(vec![0.0], vec![1]);
        let b = t.bessel(0);
        assert!((b.to_vec()[0] - 1.0).abs() < 1e-10, "J_0(0) = 1");
    }

    #[test]
    fn test_bessel_j1() {
        // J_1(0) = 0
        let t = CrowTensor::from_vec(vec![0.0], vec![1]);
        let b = t.bessel(1);
        assert!((b.to_vec()[0]).abs() < 1e-10, "J_1(0) = 0");
    }

    /// A whole number's factorial and gamma are exact: the Lanczos
    /// approximation had answered 6.000000000000007 for 3!.
    #[test]
    fn whole_factorials_and_gammas_are_exact() {
        let f = CrowTensor::from_vec(vec![0.0, 1.0, 3.0, 10.0, 20.0, 22.0], vec![6]).factorial().to_vec();
        assert_eq!(f, vec![1.0, 1.0, 6.0, 3628800.0, 2432902008176640000.0, 1124000727777607680000.0]);
        let g = CrowTensor::from_vec(vec![1.0, 4.0, 11.0], vec![3]).gamma().to_vec();
        assert_eq!(g, vec![1.0, 6.0, 3628800.0]);
        assert!((CrowTensor::from_vec(vec![0.5], vec![1]).factorial().to_vec()[0] - PI.sqrt() / 2.0).abs() < 1e-15, "½! = Γ(1.5) = √π / 2");
    }

    #[test]
    fn test_factorial() {
        let t = CrowTensor::from_vec(vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0], vec![6]);
        let f = t.factorial();
        let v = f.to_vec();
        assert!((v[0] - 1.0).abs() < 1e-10, "0! = 1");
        assert!((v[1] - 1.0).abs() < 1e-10, "1! = 1");
        assert!((v[2] - 2.0).abs() < 1e-10, "2! = 2");
        assert!((v[3] - 6.0).abs() < 1e-10, "3! = 6");
        assert!((v[4] - 24.0).abs() < 1e-10, "4! = 24");
        assert!((v[5] - 120.0).abs() < 1e-10, "5! = 120");
    }

    /// J_n(x) held to mpmath at every size of x: fifty terms of its series
    /// had been summed, which past x = 30 lost every digit (J₀(50) was
    /// −54161711422.7).
    #[test]
    fn bessel_holds_at_large_arguments() {
        for (n, x, want) in [
            (0i64, 40.0, 0.00736689058423729),
            (0, 50.0, 0.055812327669251816),
            (0, 100.0, 0.019985850304223122),
            (0, 1e6, 0.00033104301373987376),
            (1, 30.0, -0.11875106261662294),
            (3, 1000.0, -0.0048274208252039475),
            (100, 100.0, 0.09636667329586156),
            (5, 0.1, 2.6030817909644417e-9),
            (-1, 2.0, -0.5767248077568734),
            (-2, 2.0, 0.35283402861563773),
            (2, -3.5, 0.4586291841943075),
            (3, -3.5, -0.38677011171688136),
        ] {
            let got = CrowTensor::from_vec(vec![x], vec![1]).bessel(n).to_vec()[0];
            assert!((got - want).abs() <= 1e-13 + 1e-12 * want.abs(), "J_{n}({x}) is {got}, not {want}");
        }
        // an order far past its argument is below the smallest float, at once
        let far = CrowTensor::from_vec(vec![1.0, 1e6, 0.0], vec![3]);
        assert_eq!(far.bessel(3_000_000_000).to_vec(), vec![0.0; 3]);
        assert_eq!(far.bessel(2_000_000_000).to_vec(), vec![0.0; 3]);
        assert_eq!(CrowTensor::from_vec(vec![0.0], vec![1]).bessel(0).to_vec(), vec![1.0]);
        assert!(CrowTensor::from_vec(vec![f64::NAN], vec![1]).bessel(2).to_vec()[0].is_nan());
    }

    /// n choose k of whole numbers is exact, rounded once (it had come of
    /// logarithms: 50 choose 25 was 126410606437749), and between them is
    /// the gamma function's, never rounded to a whole number (5.5 choose 2,
    /// 12.375, was 12).
    #[test]
    fn choose_is_exact_for_whole_numbers_and_smooth_between() {
        let c = |n: f64, k: f64| CrowTensor::from_vec(vec![n], vec![1]).choose(&CrowTensor::from_vec(vec![k], vec![1])).to_vec()[0];
        assert_eq!(c(50.0, 25.0), 126410606437752.0);
        assert_eq!(c(56.0, 28.0), 7648690600760440.0);
        assert_eq!(c(60.0, 30.0), 118264581564861424.0);
        assert_eq!(c(100.0, 50.0), 1.008913445455642e29);
        assert_eq!(c(1029.0, 514.0), 1.429820686498904e308);
        assert_eq!(c(1e9, 2.0), 499999999500000000.0);
        assert_eq!((c(1030.0, 515.0), c(1e9, 5e8), c(1e300, 2.0)), (f64::INFINITY, f64::INFINITY, f64::INFINITY));
        assert_eq!((c(0.0, 0.0), c(3.0, 0.0), c(3.0, 3.0), c(3.0, 4.0), c(3.0, -1.0), c(1e300, 1.0)), (1.0, 1.0, 1.0, 0.0, 0.0, 1e300));
        for (n, k, want) in [(5.5, 2.0, 12.375), (5.5, 1.5, 9.0234375), (1000.5, 2.0, 499999.875), (300.25, 100.0, 4.600665959222923e81)] {
            assert!((c(n, k) / want - 1.0).abs() < 1e-11, "{n} choose {k} is {}, not {want}", c(n, k));
        }
        // (of a large n that is not whole, the logarithms had kept three digits)
        assert_eq!((c(1e12 + 0.5, 1.0), c(1e9 + 0.5, 2.0), c(5.5, 0.0), c(0.5, 0.0)), (1e12 + 0.5, 5e17, 1.0, 1.0));
        assert!(c(f64::NAN, 1.0).is_nan());
    }

    #[test]
    fn test_choose() {
        let n = CrowTensor::from_vec(vec![5.0, 5.0, 5.0, 10.0], vec![4]);
        let k = CrowTensor::from_vec(vec![0.0, 2.0, 5.0, 3.0], vec![4]);
        let c = n.choose(&k);
        let v = c.to_vec();
        assert!((v[0] - 1.0).abs() < 1e-8, "C(5,0) = 1");
        assert!((v[1] - 10.0).abs() < 1e-8, "C(5,2) = 10");
        assert!((v[2] - 1.0).abs() < 1e-8, "C(5,5) = 1");
        assert!((v[3] - 120.0).abs() < 1e-8, "C(10,3) = 120");
    }

    #[test]
    fn test_complex_create() {
        let result: (CrowTensor, CrowTensor) = CrowTensor::complex(3.0, 4.0);
        assert!((result.0.get_flat(0) - 3.0).abs() < 1e-10);
        assert!((result.1.get_flat(0) - 4.0).abs() < 1e-10);
    }

    #[test]
    fn test_magnitude() {
        let re = CrowTensor::from_vec(vec![3.0], vec![1]);
        let im = CrowTensor::from_vec(vec![4.0], vec![1]);
        let m = CrowTensor::magnitude(&re, &im);
        assert!((m.to_vec()[0] - 5.0).abs() < 1e-10, "|3+4i| = 5");
    }

    #[test]
    fn test_phase() {
        let re = CrowTensor::from_vec(vec![1.0, 0.0], vec![2]);
        let im = CrowTensor::from_vec(vec![0.0, 1.0], vec![2]);
        let p = CrowTensor::phase(&re, &im);
        let v = p.to_vec();
        assert!((v[0]).abs() < 1e-10, "phase(1+0i) = 0");
        assert!((v[1] - PI / 2.0).abs() < 1e-10, "phase(0+1i) = π/2");
    }

    #[test]
    fn test_conjugate() {
        let re = CrowTensor::from_vec(vec![3.0], vec![1]);
        let im = CrowTensor::from_vec(vec![4.0], vec![1]);
        let result: (CrowTensor, CrowTensor) = CrowTensor::conjugate(&re, &im);
        assert!((result.0.get_flat(0) - 3.0).abs() < 1e-10);
        assert!((result.1.get_flat(0) - (-4.0)).abs() < 1e-10);
    }
}

