//! The math module's builtins, once (docs/bug-classes.md §4). Each takes
//! what a Crow program hands it — sizes as ints, parameters as floats,
//! tensors — checks it, and answers the tensor or the reason. The
//! interpreter and the compiled program both call these functions through
//! the builtin table: a size the interpreter refused and the compiled
//! program cast to a huge `usize` (`zeros[-2]`: "capacity overflow") is one
//! check now. The tensor kernels below them assume what these checked.

use crate::frame::CrowFrame;
use crate::sparse::CrowSparse;
use crate::stops;
use crate::tensor::CrowTensor;

/// The sizes a constructor was handed, each a count.
fn shape(what: &str, sizes: &[i64]) -> Result<Vec<usize>, String> {
    let dims: Vec<usize> = sizes.iter().map(|&n| stops::size(what, n)).collect::<Result<_, _>>()?;
    stops::cells(what, &dims)?;
    Ok(dims)
}

/// A sample's shape: its sizes, or one value when none are given.
fn sample_shape(what: &str, sizes: &[i64]) -> Result<Vec<usize>, String> {
    let s = shape(what, sizes)?;
    Ok(if s.is_empty() { vec![1] } else { s })
}

/// `zeros[d1, d2, …]`.
pub fn zeros(sizes: &[i64]) -> Result<CrowTensor, String> {
    Ok(CrowTensor::zeros(shape("zeros", sizes)?))
}

/// `ones[d1, d2, …]`.
pub fn ones(sizes: &[i64]) -> Result<CrowTensor, String> {
    Ok(CrowTensor::ones(shape("ones", sizes)?))
}

/// `full[d1, d2, …, value]`.
pub fn full(sizes: &[i64], value: f64) -> Result<CrowTensor, String> {
    Ok(CrowTensor::full(shape("full", sizes)?, value))
}

/// `eye[n]`: the n×n identity.
pub fn eye(n: i64) -> Result<CrowTensor, String> {
    let n = stops::size("eye", n)?;
    stops::cells("eye", &[n, n])?;
    Ok(CrowTensor::eye(n))
}

/// `onehot[targets, classes]`: a row per target, 1 in its class's column
/// and 0 elsewhere — the targets a vector of whole numbers from 0 up to
/// classes − 1, each named where it is not.
pub fn onehot(targets: &CrowTensor, classes: i64) -> Result<CrowTensor, String> {
    if classes < 1 {
        return Err(format!("onehot: the count of classes is 1 or more (got {})", classes));
    }
    if targets.ndim() != 1 {
        return Err(format!("onehot: the targets are a vector, got {} dimensions", targets.ndim()));
    }
    let classes = stops::size("onehot", classes)?;
    let ts = targets.to_vec();
    let mut data = vec![0.0; stops::cells("onehot", &[ts.len(), classes])?];
    for (r, &t) in ts.iter().enumerate() {
        if t.fract() != 0.0 || t < 0.0 || t >= classes as f64 {
            return Err(format!("onehot: {} is not a class of {} (0 to {})", t, classes, classes - 1));
        }
        if let Some(cell) = data.get_mut(r * classes + t as usize) {
            *cell = 1.0;
        }
    }
    Ok(CrowTensor::from_vec(data, vec![ts.len(), classes]))
}

/// `linspace[start, stop, n]`: n evenly spaced values, both ends included.
pub fn linspace(start: f64, stop: f64, n: i64) -> Result<CrowTensor, String> {
    Ok(CrowTensor::linspace(start, stop, stops::size("linspace", n)?))
}

/// `arange[start, stop, step]`: from start toward stop, stop excluded.
pub fn arange(start: f64, stop: f64, step: f64) -> Result<CrowTensor, String> {
    if step == 0.0 {
        return Err("arange: step cannot be zero".to_string());
    }
    // as many numbers as a value may hold, counted before any is made
    let count = ((stop - start) / step).ceil();
    if count > crate::stops::MOST as f64 {
        return Err(crate::stops::too_large("arange", count as u128));
    }
    Ok(CrowTensor::arange(start, stop, step))
}

/// `diag[t]`: a vector's diagonal matrix, or a matrix's diagonal.
pub fn diag(t: &CrowTensor) -> Result<CrowTensor, String> {
    CrowTensor::diag(t)
}

/// `uniform[low, high, d1, …]`.
pub fn uniform(low: f64, high: f64, sizes: &[i64]) -> Result<CrowTensor, String> {
    Ok(CrowTensor::rand_range(sample_shape("uniform", sizes)?, low, high))
}

/// `poisson[lambda, d1, …]`.
pub fn poisson(lambda: f64, sizes: &[i64]) -> Result<CrowTensor, String> {
    CrowTensor::poisson(sample_shape("poisson", sizes)?, lambda)
}

/// `bernoulli[p, d1, …]`.
pub fn bernoulli(p: f64, sizes: &[i64]) -> Result<CrowTensor, String> {
    CrowTensor::bernoulli(sample_shape("bernoulli", sizes)?, p)
}

/// `gamma_dist[alpha, beta, d1, …]`.
pub fn gamma_dist(alpha: f64, beta: f64, sizes: &[i64]) -> Result<CrowTensor, String> {
    CrowTensor::gamma_dist(sample_shape("gamma_dist", sizes)?, alpha, beta)
}

/// `beta_dist[alpha, beta, d1, …]`.
pub fn beta_dist(alpha: f64, beta: f64, sizes: &[i64]) -> Result<CrowTensor, String> {
    CrowTensor::beta_dist(sample_shape("beta_dist", sizes)?, alpha, beta)
}

/// `exponential[lambda, d1, …]`.
pub fn exponential(lambda: f64, sizes: &[i64]) -> Result<CrowTensor, String> {
    CrowTensor::exponential(sample_shape("exponential", sizes)?, lambda)
}

// ── linear algebra ──────────────────────────────────────────────────
// The kernels take a matrix of the right shape; these check it, so a
// vector, a rank-3 tensor or a rectangle where a square is needed is the
// program's reason, never a kernel's panic.

/// The rows and columns of a matrix.
fn matrix(what: &str, t: &CrowTensor) -> Result<(usize, usize), String> {
    match t.shape() {
        [r, c] => Ok((*r, *c)),
        s => Err(format!("{}: expected a matrix (2D), got a {}D tensor", what, s.len())),
    }
}

/// The side of a square matrix.
fn square(what: &str, t: &CrowTensor) -> Result<usize, String> {
    let (r, c) = matrix(what, t)?;
    if r != c {
        return Err(format!("{}: the matrix must be square, got {}×{}", what, r, c));
    }
    Ok(r)
}

/// `det[a]`.
pub fn det(a: &CrowTensor) -> Result<f64, String> {
    square("det", a)?;
    Ok(a.det())
}

/// `inv[a]`.
pub fn inv(a: &CrowTensor) -> Result<CrowTensor, String> {
    square("inv", a)?;
    Ok(a.inv())
}

/// `svd[a]`: `[u, s, vt]`.
pub fn svd(a: &CrowTensor) -> Result<Vec<CrowTensor>, String> {
    matrix("svd", a)?;
    let (u, s, vt) = a.svd_decomp()?;
    Ok(vec![u, s, vt])
}

/// `qr[a]`: `[q, r]`.
pub fn qr(a: &CrowTensor) -> Result<Vec<CrowTensor>, String> {
    matrix("qr", a)?;
    let (q, r) = a.qr_decomp();
    Ok(vec![q, r])
}

/// `cholesky[a]`: the lower factor of a positive definite matrix.
pub fn cholesky(a: &CrowTensor) -> Result<CrowTensor, String> {
    square("cholesky", a)?;
    a.cholesky_decomp()
}

/// `eigen[a]`: `[real parts, imaginary parts]` of the eigenvalues.
pub fn eigen(a: &CrowTensor) -> Result<Vec<CrowTensor>, String> {
    square("eigen", a)?;
    let (re, im) = a.eigen_decomp()?;
    Ok(vec![re, im])
}

/// `norm[t]`: the Euclidean norm of every element.
pub fn norm(t: &CrowTensor) -> f64 {
    t.norm(2.0)
}

/// `norm[t, p]`.
pub fn norm_p(t: &CrowTensor, p: f64) -> f64 {
    t.norm(p)
}

/// `dot[a, b]`: of two vectors of one length.
pub fn dot(a: &CrowTensor, b: &CrowTensor) -> Result<f64, String> {
    if a.len() != b.len() {
        return Err(format!("dot: the vectors must be one length, got {} and {}", a.len(), b.len()));
    }
    Ok(a.dot(b))
}

/// `pinv[a]`: the pseudo-inverse.
pub fn pinv(a: &CrowTensor) -> Result<CrowTensor, String> {
    matrix("pinv", a)?;
    a.pinv()
}

/// `lstsq[a, b]`: the least-squares solution of `a x = b`.
pub fn lstsq(a: &CrowTensor, b: &CrowTensor) -> Result<CrowTensor, String> {
    let (rows, _) = matrix("lstsq", a)?;
    let b_rows = b.shape().first().copied().unwrap_or(0);
    if b.shape().len() > 2 || b_rows != rows {
        return Err(format!("lstsq: b must have the matrix's {} rows, got shape {:?}", rows, b.shape()));
    }
    a.lstsq(b)
}

/// `triu[a]`.
pub fn triu(a: &CrowTensor) -> Result<CrowTensor, String> {
    matrix("triu", a)?;
    Ok(a.triu())
}

/// `tril[a]`.
pub fn tril(a: &CrowTensor) -> Result<CrowTensor, String> {
    matrix("tril", a)?;
    Ok(a.tril())
}

/// `rank[a]`.
pub fn rank(a: &CrowTensor) -> Result<i64, String> {
    matrix("rank", a)?;
    Ok(a.rank()? as i64)
}

/// `cond[a]`.
pub fn cond(a: &CrowTensor) -> Result<f64, String> {
    matrix("cond", a)?;
    a.cond()
}


// ── reductions, shapes, selection ───────────────────────────────────
// An axis, a shape or a length a program gets wrong is the reason here;
// the kernels assert it, and panicked both modes (`sum[t, 5]`,
// `reshape[t, 7]`, `transpose` of a vector).

/// An axis of `t`: 0 up to its rank.
fn axis(what: &str, t: &CrowTensor, axis: i64) -> Result<usize, String> {
    match usize::try_from(axis) {
        Ok(a) if a < t.ndim() => Ok(a),
        _ => Err(format!("{}: axis {} is out of range for a {}D tensor", what, axis, t.ndim())),
    }
}

/// `sum[xs]` of a list of ints: an int, every digit within 64 bits (the
/// width pass hands a sum that may pass them to `int::sum`).
pub fn sum_ints(xs: Vec<i64>) -> Result<i64, String> {
    crate::stops::sum(&xs)
}

/// `sum[t]`.
pub fn sum(t: &CrowTensor) -> f64 {
    t.sum()
}

/// `sum[t, axis]`.
pub fn sum_axis(t: &CrowTensor, ax: i64) -> Result<CrowTensor, String> {
    Ok(t.sum_axis(axis("sum", t, ax)?))
}

/// `mean[t]`.
pub fn mean(t: &CrowTensor) -> f64 {
    t.mean()
}

/// `mean[t, axis]`.
pub fn mean_axis(t: &CrowTensor, ax: i64) -> Result<CrowTensor, String> {
    Ok(t.mean_axis(axis("mean", t, ax)?))
}

/// `min[t]` of a tensor: its smallest number, NaN where it holds one (as
/// numpy's); of none the program stops, as numpy's and Python's raise — no
/// number is the smallest (it had answered +inf).
pub fn min(t: &CrowTensor) -> Result<f64, String> {
    if t.len() == 0 {
        return Err("min of nothing: an empty tensor has no smallest number".to_string());
    }
    Ok(t.min())
}

/// `min[t, axis]`: an axis of no numbers stops the program, as `min[t]` of
/// none does.
pub fn min_axis(t: &CrowTensor, ax: i64) -> Result<CrowTensor, String> {
    let a = axis("min", t, ax)?;
    if t.shape().get(a) == Some(&0) {
        return Err(format!("min along axis {} of nothing: an empty axis has no smallest number", a));
    }
    Ok(t.min_axis(a))
}

/// `max[t]` of a tensor: its largest number, NaN where it holds one; of
/// none the program stops (it had answered -inf).
pub fn max(t: &CrowTensor) -> Result<f64, String> {
    if t.len() == 0 {
        return Err("max of nothing: an empty tensor has no largest number".to_string());
    }
    Ok(t.max())
}

/// `max[t, axis]`: an axis of no numbers stops the program.
pub fn max_axis(t: &CrowTensor, ax: i64) -> Result<CrowTensor, String> {
    let a = axis("max", t, ax)?;
    if t.shape().get(a) == Some(&0) {
        return Err(format!("max along axis {} of nothing: an empty axis has no largest number", a));
    }
    Ok(t.max_axis(a))
}

/// `prod[t]`.
pub fn prod(t: &CrowTensor) -> f64 {
    t.prod()
}

/// `prod[t, axis]`.
pub fn prod_axis(t: &CrowTensor, ax: i64) -> Result<CrowTensor, String> {
    Ok(t.prod_axis(axis("prod", t, ax)?))
}

/// `argmax[t]`: the flat index of the largest value, 0 of an empty tensor.
pub fn argmax(t: &CrowTensor) -> i64 {
    t.argmax() as i64
}

/// `argmin[t]`.
pub fn argmin(t: &CrowTensor) -> i64 {
    t.argmin() as i64
}

/// `cumsum[t]`.
pub fn cumsum(t: &CrowTensor) -> CrowTensor {
    t.cumsum()
}

/// `cumprod[t]`.
pub fn cumprod(t: &CrowTensor) -> CrowTensor {
    t.cumprod()
}

/// `argsort[t]`: the indices that would sort the numbers, ascending — a
/// list of ints, as `range` answers one, so an index into it reads an int
/// (it had answered a tensor, whose items read as floats and could index
/// nothing).
pub fn argsort(t: &CrowTensor) -> Vec<i64> {
    t.argsort().to_vec().into_iter().map(|v| v as i64).collect()
}

/// `topk[t, k]`: the k largest values, largest first; all of them when k
/// is past the length.
pub fn topk(t: &CrowTensor, k: i64) -> Result<CrowTensor, String> {
    Ok(t.topk(stops::size("topk", k)?))
}

/// `unique[t]`: the distinct values, sorted.
pub fn unique(t: &CrowTensor) -> CrowTensor {
    t.unique()
}

/// `where[cond, a, b]`: a's value where cond holds, b's elsewhere.
/// The rows of a matrix, or the numbers of a vector, where the mask is
/// true: `t[labels eq j]` (spec, Arrays). A mask of another length than the
/// tensor's first axis stops.
/// `t[mask]` of a tensor of two axes or more by a mask of its own shape
/// (what `t gt x` answers): its numbers where the mask is true, in row
/// order, as a vector — numpy's boolean index. A mask of another shape
/// stops. The mask arrives as its numbers (true 1, false 0).
pub fn pick_numbers(t: &CrowTensor, mask: &CrowTensor) -> Result<CrowTensor, String> {
    if t.shape() != mask.shape() {
        return Err(format!("a mask of shape {:?} picks from a tensor of shape {:?}: they must be one shape", mask.shape(), t.shape()));
    }
    let data: Vec<f64> = t.to_vec().into_iter().zip(mask.to_vec()).filter(|(_, m)| *m != 0.0).map(|(x, _)| x).collect();
    let n = data.len();
    Ok(CrowTensor::from_vec(data, vec![n]))
}

pub fn pick_rows(t: &CrowTensor, mask: &[bool]) -> Result<CrowTensor, String> {
    let shape = t.shape().to_vec();
    let Some(&n) = shape.first() else {
        return Err("a mask picks from a vector or a matrix, not from a number".to_string());
    };
    if mask.len() != n {
        return Err(format!("a mask of {} picks from {} rows: they must be as long as each other", mask.len(), n));
    }
    let row: usize = shape.iter().skip(1).product();
    let data = t.to_vec();
    let mut out = Vec::with_capacity(data.len());
    let mut kept = 0usize;
    for (i, &m) in mask.iter().enumerate() {
        if m {
            let piece = data.get(i * row..(i + 1) * row).ok_or_else(|| "the tensor's data is shorter than its shape".to_string())?;
            out.extend_from_slice(piece);
            kept += 1;
        }
    }
    let mut picked = shape;
    if let Some(first) = picked.first_mut() {
        *first = kept;
    }
    Ok(CrowTensor::from_vec(out, picked))
}

pub fn where_(cond: &CrowTensor, a: &CrowTensor, b: &CrowTensor) -> Result<CrowTensor, String> {
    if cond.len() != a.len() || cond.len() != b.len() {
        return Err(format!("where: cond, a and b must be one length, got {}, {} and {}", cond.len(), a.len(), b.len()));
    }
    let picked = cond.where_cond(a, b);
    // the shape the three broadcast to, which the program is compiled with:
    // a mask of no rows does not hold how long they would be, so a and b say
    // (`where[z lt 1.0, z, z]` of zeros[0, 3] had lost its columns). Shapes
    // that do not broadcast, or do to more numbers, leave the condition's
    let mut shape = if cond.is_empty() { a.shape().to_vec() } else { cond.shape().to_vec() };
    for t in [a, b] {
        if CrowTensor::meets_shapes(&shape, t.shape(), "where").is_err() {
            return Ok(picked);
        }
        shape = CrowTensor::broadcast_shape(&shape, t.shape());
    }
    let same = picked.shape() == shape || CrowTensor::numel(&shape) != picked.len();
    Ok(if same { picked } else { picked.reshape(shape) })
}

/// `reshape[t, d1, d2, …]`: the same values in a new shape of as many.
/// `sys.shaped[t, dims]`: the tensor's values in the shape the list of
/// sizes names — `reshape` given its sizes as a list, as a Crow function's
/// rest arrives (`randn`, written in Crow, shapes its draws with it).
pub fn shaped(t: &CrowTensor, dims: Vec<i64>) -> Result<CrowTensor, String> {
    reshape(t, &dims)
}

pub fn reshape(t: &CrowTensor, sizes: &[i64]) -> Result<CrowTensor, String> {
    let shape: Vec<usize> = sizes.iter().map(|&n| stops::size("reshape", n)).collect::<Result<_, _>>()?;
    let n = stops::cells("reshape", &shape)?;
    if n != t.len() {
        return Err(format!("reshape: {} values cannot fill shape {:?} ({} values)", t.len(), shape, n));
    }
    Ok(t.reshape(shape))
}

/// `flatten[t]`.
pub fn flatten(t: &CrowTensor) -> CrowTensor {
    t.flatten()
}

/// `transpose[t]`: its last two dimensions swapped.
pub fn transpose(t: &CrowTensor) -> Result<CrowTensor, String> {
    if t.ndim() < 2 {
        return Err(format!("transpose: needs at least 2 dimensions, got {}", t.ndim()));
    }
    Ok(t.transpose())
}

/// `clip[t, lo, hi]`.
pub fn clip(t: &CrowTensor, lo: f64, hi: f64) -> CrowTensor {
    t.clip(lo, hi)
}

/// `atan2[y, x]`, element-wise, the shapes broadcasting.
pub fn atan2(y: &CrowTensor, x: &CrowTensor) -> Result<CrowTensor, String> {
    y.meets(x, "atan2")?;
    Ok(y.atan2(x))
}

/// `atan2[y, x]` of two numbers, by the tensor's rule (two numbers had been
/// refused, where `sin` of one is its number; Rosetta Code, Distance and
/// Bearing).
pub fn atan2_n(y: f64, x: f64) -> f64 {
    y.atan2(x)
}

// ── element-wise ────────────────────────────────────────────────────
// Each takes a number or a tensor, one rule for both: a number is the
// tensor's rule applied to one value, not a Rust method of its own
// (`sign[0.0]` was 1 compiled, from f64::signum, and 0 interpreted, from
// the tensor's rule). The tensor forms keep their GPU dispatch.

/// The sign of a value: 1, -1, or 0 for zero.
fn sign_of(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// The sine of a number, a libm call of its own. LLVM fuses a sine and a
/// cosine of one value into one call wherever it sees both
/// (`__sincos_stret` on Apple's platforms), and that call answers the last
/// digit differently from `sin` now and then: a release build, where the
/// two calls of `sin[t]` and `cos[t]` are inlined into the program's
/// function, had printed other sines than `crow run -i` and `crow run`
/// (tests/sine_alone.rs). Never inlined, so no build sees the pair; every
/// sine and cosine the runtime and a generated program compute go through
/// these two.
#[inline(never)]
pub fn sine(x: f64) -> f64 {
    x.sin()
}

/// The cosine of a number, a libm call of its own (`sine` says why).
#[inline(never)]
pub fn cosine(x: f64) -> f64 {
    x.cos()
}

macro_rules! elementwise {
    ($($number:ident, $tensor:ident, $rule:expr, $method:ident;)*) => {
        $(
            /// Of a number.
            pub fn $number(x: f64) -> f64 {
                let rule: fn(f64) -> f64 = $rule;
                rule(x)
            }
            /// Of a tensor, value by value.
            pub fn $tensor(t: &CrowTensor) -> CrowTensor {
                t.$method()
            }
        )*
    };
}

elementwise! {
    exp_n, exp_t, |x| x.exp(), exp;
    ln_n, ln_t, |x| x.ln(), log;
    log2_n, log2_t, |x| x.log2(), log2;
    log10_n, log10_t, |x| x.log10(), log10;
    log1p_n, log1p_t, |x| x.ln_1p(), log1p;
    expm1_n, expm1_t, |x| x.exp_m1(), expm1;
    sin_n, sin_t, sine, sin;
    cos_n, cos_t, cosine, cos;
    tan_n, tan_t, |x| x.tan(), tan;
    asin_n, asin_t, |x| x.asin(), asin;
    acos_n, acos_t, |x| x.acos(), acos;
    atan_n, atan_t, |x| x.atan(), atan;
    sinh_n, sinh_t, |x| x.sinh(), sinh;
    cosh_n, cosh_t, |x| x.cosh(), cosh;
    tanh_n, tanh_t, |x| x.tanh(), tanh;
    sign_n, sign_t, sign_of, sign;
}

/// `abs`, `sqrt`, `floor`, `ceil`, `round` of a tensor; of a number they are
/// the core builtins.
pub fn abs_t(t: &CrowTensor) -> CrowTensor {
    t.abs()
}
pub fn sqrt_t(t: &CrowTensor) -> CrowTensor {
    t.sqrt()
}
pub fn floor_t(t: &CrowTensor) -> CrowTensor {
    t.floor()
}
pub fn ceil_t(t: &CrowTensor) -> CrowTensor {
    t.ceil()
}
pub fn round_t(t: &CrowTensor) -> CrowTensor {
    t.round()
}


// ── signal, special functions, complex numbers, draws ───────────────
// A rank, a window or a count a program gets wrong is the reason here;
// the kernels asserted it (`fft` of a matrix, `stft` with a hop of 0,
// `choice` of more than there are).

/// A tensor of exactly `n` dimensions.
fn dims(what: &str, t: &CrowTensor, n: usize) -> Result<(), String> {
    if t.ndim() != n {
        return Err(format!("{}: expected a {}D tensor, got {}D", what, n, t.ndim()));
    }
    Ok(())
}

/// A window's size and hop, each at least 1.
fn window(what: &str, win: i64, hop: i64) -> Result<(usize, usize), String> {
    let (w, h) = (stops::size(what, win)?, stops::size(what, hop)?);
    if w == 0 || h == 0 {
        return Err(format!("{}: the window and the hop must be at least 1, got {} and {}", what, w, h));
    }
    Ok((w, h))
}

/// A complex number's parts, `[real, imag]`.
fn parts<'a>(what: &str, c: &'a [CrowTensor]) -> Result<(&'a CrowTensor, &'a CrowTensor), String> {
    match c {
        [re, im] => Ok((re, im)),
        _ => Err(format!("{}: expected a complex value [real, imag], got {} parts", what, c.len())),
    }
}

/// `fft[t]`: `[real, imag]` of a vector's transform.
pub fn fft(t: &CrowTensor) -> Result<Vec<CrowTensor>, String> {
    dims("fft", t, 1)?;
    let (re, im) = t.fft();
    Ok(vec![re, im])
}

/// `ifft[re, im]`.
pub fn ifft(re: &CrowTensor, im: &CrowTensor) -> Result<CrowTensor, String> {
    dims("ifft", re, 1)?;
    if re.shape() != im.shape() {
        return Err(format!("ifft: the real and imaginary parts must be one shape, got {:?} and {:?}", re.shape(), im.shape()));
    }
    Ok(CrowTensor::ifft(re, im))
}

/// `fft2[m]`: `[real, imag]` of a matrix's transform.
pub fn fft2(t: &CrowTensor) -> Result<Vec<CrowTensor>, String> {
    dims("fft2", t, 2)?;
    let (re, im) = t.fft2();
    Ok(vec![re, im])
}

/// `conv[a, k]`: of two vectors.
pub fn conv(a: &CrowTensor, k: &CrowTensor) -> Result<CrowTensor, String> {
    dims("conv", a, 1)?;
    dims("conv", k, 1)?;
    not_empty("conv", a, k)?;
    Ok(a.conv(k))
}

/// `conv2d[a, k]`: of two matrices.
pub fn conv2d(a: &CrowTensor, k: &CrowTensor) -> Result<CrowTensor, String> {
    dims("conv2d", a, 2)?;
    dims("conv2d", k, 2)?;
    not_empty("conv2d", a, k)?;
    Ok(a.conv2d(k))
}

/// A convolution's signal and kernel each hold a number, as numpy's do
/// (`conv[[], []]` had overflowed counting its answer, `0 + 0 - 1`, and one
/// empty side had answered zeros — crow check --self's pairs).
fn not_empty(who: &str, a: &CrowTensor, k: &CrowTensor) -> Result<(), String> {
    if a.is_empty() || k.is_empty() {
        return Err(format!("{}: a signal and a kernel of one number or more, and {} is empty", who, if a.is_empty() { "the signal" } else { "the kernel" }));
    }
    Ok(())
}

/// `hamming[n]`.
pub fn hamming(n: i64) -> Result<CrowTensor, String> {
    Ok(CrowTensor::hamming(stops::size("hamming", n)?))
}

/// `hanning[n]`.
pub fn hanning(n: i64) -> Result<CrowTensor, String> {
    Ok(CrowTensor::hanning(stops::size("hanning", n)?))
}

/// `stft[t, window, hop]`: `[real, imag]` frames.
pub fn stft(t: &CrowTensor, win: i64, hop: i64) -> Result<Vec<CrowTensor>, String> {
    dims("stft", t, 1)?;
    let (w, h) = window("stft", win, hop)?;
    let (re, im) = t.stft(w, h);
    Ok(vec![re, im])
}

/// `spectrogram[t, window, hop]`.
pub fn spectrogram(t: &CrowTensor, win: i64, hop: i64) -> Result<CrowTensor, String> {
    dims("spectrogram", t, 1)?;
    let (w, h) = window("spectrogram", win, hop)?;
    Ok(t.spectrogram(w, h))
}

/// `lowpass[t, cutoff, sample_rate]`.
pub fn lowpass(t: &CrowTensor, cutoff: f64, rate: f64) -> Result<CrowTensor, String> {
    dims("lowpass", t, 1)?;
    Ok(t.lowpass(cutoff, rate))
}

/// `highpass[t, cutoff, sample_rate]`.
pub fn highpass(t: &CrowTensor, cutoff: f64, rate: f64) -> Result<CrowTensor, String> {
    dims("highpass", t, 1)?;
    Ok(t.highpass(cutoff, rate))
}

/// `bandpass[t, low, high, sample_rate]`.
pub fn bandpass(t: &CrowTensor, low: f64, high: f64, rate: f64) -> Result<CrowTensor, String> {
    dims("bandpass", t, 1)?;
    Ok(t.bandpass(low, high, rate))
}

/// `gamma[t]`, value by value.
pub fn gamma(t: &CrowTensor) -> CrowTensor {
    t.gamma()
}

/// `erf[t]`.
/// `erf[x]` of a number.
pub fn erf_n(x: f64) -> f64 {
    crate::special::erf_scalar(x)
}

/// a × b + c rounded once: the fused multiply-add a compiled loop
/// accumulates with (pandas's rolling kernels, scikit-learn's row norms,
/// scipy's sparse products), so a sum held to one runs with it.
pub fn fma(a: f64, b: f64, c: f64) -> f64 {
    a.mul_add(b, c)
}

pub fn erf(t: &CrowTensor) -> CrowTensor {
    t.erf()
}

/// `factorial[t]`: Γ(x + 1).
pub fn factorial(t: &CrowTensor) -> CrowTensor {
    t.factorial()
}

/// `bessel[t, n]`: of the first kind, order n.
pub fn bessel(t: &CrowTensor, n: i64) -> CrowTensor {
    t.bessel(n)
}

/// `choose[n, k]`, the shapes broadcasting.
pub fn choose(n: &CrowTensor, k: &CrowTensor) -> Result<CrowTensor, String> {
    n.meets(k, "choose")?;
    Ok(n.choose(k))
}

/// `complex[re, im]`: the pair `[real, imag]`.
pub fn complex(re: f64, im: f64) -> Vec<CrowTensor> {
    let (r, i) = CrowTensor::complex(re, im);
    vec![r, i]
}

/// `real[c]`.
pub fn real(c: &[CrowTensor]) -> Result<CrowTensor, String> {
    Ok(parts("real", c)?.0.clone())
}

/// `imag[c]`.
pub fn imag(c: &[CrowTensor]) -> Result<CrowTensor, String> {
    Ok(parts("imag", c)?.1.clone())
}

/// `magnitude[c]`.
pub fn magnitude(c: &[CrowTensor]) -> Result<CrowTensor, String> {
    let (re, im) = parts("magnitude", c)?;
    re.meets(im, "magnitude")?;
    Ok(CrowTensor::magnitude(re, im))
}

/// `phase[c]`.
pub fn phase(c: &[CrowTensor]) -> Result<CrowTensor, String> {
    let (re, im) = parts("phase", c)?;
    re.meets(im, "phase")?;
    Ok(CrowTensor::phase(re, im))
}

/// `conjugate[c]`.
pub fn conjugate(c: &[CrowTensor]) -> Result<Vec<CrowTensor>, String> {
    let (re, im) = parts("conjugate", c)?;
    let (r, i) = CrowTensor::conjugate(re, im);
    Ok(vec![r, i])
}

/// `seed[n]`: every later draw repeats (a negative seed is read as the
/// unsigned number of its bits, in both modes).
pub fn seed(n: i64) {
    crate::rng::set_seed(n as u64);
}

/// `shuffle[t]`.
pub fn shuffle(t: &CrowTensor) -> CrowTensor {
    t.shuffle()
}

/// `choice[t, n]`: n values drawn without replacement.
pub fn choice(t: &CrowTensor, n: i64) -> Result<CrowTensor, String> {
    let n = stops::size("choice", n)?;
    if n > t.len() {
        return Err(format!("choice: cannot draw {} values from {}", n, t.len()));
    }
    Ok(t.choice(n))
}

/// `permutation[n]`.
pub fn permutation(n: i64) -> Result<CrowTensor, String> {
    Ok(CrowTensor::permutation(stops::size("permutation", n)?))
}

/// `mod[a, b]` of two tensors, the shapes broadcasting.
pub fn modulo(a: &CrowTensor, b: &CrowTensor) -> Result<CrowTensor, String> {
    a.meets(b, "mod")?;
    Ok(a.modulo(b))
}

/// `mod[a, n]` of a tensor by a number.
pub fn modulo_by(a: &CrowTensor, n: f64) -> CrowTensor {
    a.modulo_scalar(n)
}


// ── sparse matrices, solving, stacking, conversion ──────────────────

/// A whole, non-negative number a tensor holds, as a count or an index.
fn whole(what: &str, x: f64) -> Result<usize, String> {
    if x >= 0.0 && x.fract() == 0.0 && x < usize::MAX as f64 {
        return Ok(x as usize);
    }
    Err(format!("{}: {} is not a whole number of 0 or more", what, x))
}

/// `sparse[m]`: a matrix's non-zero entries.
pub fn sparse(m: &CrowTensor) -> Result<CrowSparse, String> {
    matrix("sparse", m)?;
    Ok(CrowSparse::from_dense(m))
}

/// `sparse[rows, cols, vals, shape]`: from its entries; an entry outside
/// the shape is the reason (it panicked the sparse kernel).
pub fn sparse_coo(rows: &CrowTensor, cols: &CrowTensor, vals: &CrowTensor, shape: &CrowTensor) -> Result<CrowSparse, String> {
    let shape = shape.to_vec();
    let [nr, nc] = shape[..] else {
        return Err(format!("sparse: the shape must be [rows, cols], got {} values", shape.len()));
    };
    let (nr, nc) = (whole("sparse", nr)?, whole("sparse", nc)?);
    let (r, c, v) = (rows.to_vec(), cols.to_vec(), vals.to_vec());
    if r.len() != c.len() || c.len() != v.len() {
        return Err(format!("sparse: rows, cols and vals must be one length, got {}, {} and {}", r.len(), c.len(), v.len()));
    }
    let mut ri = Vec::with_capacity(r.len());
    let mut ci = Vec::with_capacity(c.len());
    for (&x, &y) in r.iter().zip(c.iter()) {
        let (i, j) = (whole("sparse", x)?, whole("sparse", y)?);
        if i >= nr || j >= nc {
            return Err(format!("sparse: the entry ({}, {}) is outside a {}×{} matrix", i, j, nr, nc));
        }
        ri.push(i);
        ci.push(j);
    }
    Ok(CrowSparse::from_coo(&ri, &ci, &v, nr, nc))
}

/// `dense[s]`: every cell of the matrix, where a value may hold as many.
pub fn dense(s: &CrowSparse) -> Result<CrowTensor, String> {
    let (r, c) = s.shape();
    stops::cells("dense", &[r, c])?;
    Ok(s.to_dense())
}

/// `dense[t]` of a tensor: itself.
pub fn dense_of(t: &CrowTensor) -> CrowTensor {
    t.clone()
}

/// `nnz[s]`: how many entries it stores.
pub fn nnz(s: &CrowSparse) -> i64 {
    s.nnz() as i64
}

/// `spmv[s, v]`.
pub fn spmv(s: &CrowSparse, v: &CrowTensor) -> Result<CrowTensor, String> {
    s.matmul_dense(v)
}

/// The rows `b` must have to be solved against an n×n matrix.
fn solvable(what: &str, n: usize, b: &CrowTensor) -> Result<(), String> {
    let rows = b.shape().first().copied().unwrap_or(0);
    if b.ndim() > 2 || rows != n {
        return Err(format!("{}: b must have the matrix's {} rows, got shape {:?}", what, n, b.shape()));
    }
    Ok(())
}

/// `solve[a, b]`: x where a x = b.
pub fn solve(a: &CrowTensor, b: &CrowTensor) -> Result<CrowTensor, String> {
    let n = square("solve", a)?;
    solvable("solve", n, b)?;
    Ok(a.solve(b))
}

/// `solve[s, b]` of a sparse matrix.
pub fn solve_sparse(s: &CrowSparse, b: &CrowTensor) -> Result<CrowTensor, String> {
    let (r, c) = s.shape();
    if r != c {
        return Err(format!("solve: the matrix must be square, got {}×{}", r, c));
    }
    solvable("solve", r, b)?;
    stops::cells("solve", &[r, c])?;
    Ok(s.solve(b))
}

/// `stack[ts, axis]`: tensors of one shape along a new axis.
pub fn stack_axis(ts: &[CrowTensor], axis: i64) -> Result<CrowTensor, String> {
    let Some(first) = ts.first() else {
        return Err("stack: needs at least one tensor".to_string());
    };
    if let Some(other) = ts.iter().find(|t| t.shape() != first.shape()) {
        return Err(format!("stack: the tensors must be one shape, got {:?} and {:?}", first.shape(), other.shape()));
    }
    let axis = match usize::try_from(axis) {
        Ok(a) if a <= first.ndim() => a,
        _ => return Err(format!("stack: axis {} is out of range for {}D tensors", axis, first.ndim())),
    };
    Ok(CrowTensor::stack(ts, axis))
}

/// `stack[ts]`.
pub fn stack(ts: &[CrowTensor]) -> Result<CrowTensor, String> {
    stack_axis(ts, 0)
}

/// `stack[t, axis]` of a tensor: its rows restacked (a literal list of
/// tensors is a tensor already).
pub fn stack_rows_axis(t: &CrowTensor, axis: i64) -> Result<CrowTensor, String> {
    stack_axis(&t.rows(), axis)
}

/// `stack[t]` of a tensor.
pub fn stack_rows(t: &CrowTensor) -> Result<CrowTensor, String> {
    stack_rows_axis(t, 0)
}

/// `tensor[t]` of a tensor or a list of numbers: placed on the GPU under
/// `gpu[]`, as every constructor is (a program's tensors made of lists had
/// stayed on the CPU, and a network trained under `gpu[]` ran there).
pub fn tensor(t: &CrowTensor) -> CrowTensor {
    t.clone().maybe_to_gpu()
}

/// `tensor[df]`: a frame's numeric columns as a matrix.
pub fn tensor_of_frame(f: &CrowFrame) -> Result<CrowTensor, String> {
    let (data, rows, cols) = crate::frame::frame_to_tensor_data(f, None)?;
    Ok(CrowTensor::from_vec(data, vec![rows, cols]).maybe_to_gpu())
}

/// `tensor[df, columns]`.
pub fn tensor_of_columns(f: &CrowFrame, cols: &[String]) -> Result<CrowTensor, String> {
    let (data, rows, n) = crate::frame::frame_to_tensor_data(f, Some(cols))?;
    Ok(CrowTensor::from_vec(data, vec![rows, n]).maybe_to_gpu())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_is_checked_once_for_both_modes() {
        assert_eq!(zeros(&[2, 3]).map(|t| t.shape().to_vec()), Ok(vec![2, 3]));
        assert_eq!(zeros(&[-2]).map(|_| ()), Err("zeros: a size cannot be negative (got -2)".to_string()));
        assert_eq!(eye(-1).map(|_| ()), Err("eye: a size cannot be negative (got -1)".to_string()));
        assert_eq!(full(&[2], 7.0).map(|t| t.to_vec()), Ok(vec![7.0, 7.0]));
        assert_eq!(arange(0.0, 1.0, 0.0).map(|_| ()), Err("arange: step cannot be zero".to_string()));
        assert_eq!(linspace(0.0, 1.0, 3).map(|t| t.to_vec()), Ok(vec![0.0, 0.5, 1.0]));
    }

    /// A shape whose sizes multiply past 64 bits is too large in Crow's
    /// words, a size of 0 among them or not (it had stopped as an integer
    /// overflow).
    #[test]
    fn a_shape_past_sixty_four_bits_is_too_large() {
        let one = CrowTensor::from_vec(vec![1.0], vec![1]);
        let none = CrowTensor::from_vec(vec![], vec![0]);
        for (made, what) in [
            (reshape(&one, &[1 << 33, 1 << 33]), "reshape"),
            (reshape(&none, &[0, 1 << 33, 1 << 33]), "reshape"),
            (zeros(&[0, 1 << 33, 1 << 33]), "zeros"),
            (full(&[1 << 33, 0, 1 << 33], 1.0), "full"),
            (zeros(&[1 << 33, 1 << 33]), "zeros"),
        ] {
            let e = made.map(|t| t.shape().to_vec()).expect_err("a shape past 64 bits");
            assert!(e.starts_with(&format!("{what}: a size too large to hold")), "{e}");
        }
        assert_eq!(reshape(&none, &[0, 7]).map(|t| t.shape().to_vec()), Ok(vec![0, 7]));
        assert_eq!(zeros(&[3, 0]).map(|t| t.shape().to_vec()), Ok(vec![3, 0]));
    }

    /// The size of a complex number whose parts squared pass what a float
    /// holds, either way: 3·10^200 and 4·10^200 had measured inf, and
    /// 3·10^-200 and 4·10^-200, 0.
    #[test]
    fn a_magnitude_squares_no_part_out_of_range() {
        let m = |a: f64, b: f64| magnitude(&complex(a, b)).map(|t| t.to_vec()[0]).expect("two parts");
        for scale in [1e200, 1e-200] {
            let got = m(3.0 * scale, 4.0 * scale);
            assert!((got / (5.0 * scale) - 1.0).abs() < 1e-15, "{got}");
        }
        assert_eq!((m(3.0, 4.0), m(0.0, 0.0), m(-2.0, 0.0)), (5.0, 0.0, 2.0));
    }

    #[test]
    fn a_distributions_parameters_are_checked() {
        assert_eq!(poisson(-1.0, &[]).map(|_| ()), Err("poisson: lambda must be > 0".to_string()));
        assert_eq!(bernoulli(2.0, &[3]).map(|_| ()), Err("bernoulli: p must be in [0, 1]".to_string()));
        assert_eq!(exponential(-1.0, &[]).map(|_| ()), Err("exponential: lambda must be 0 or more".to_string()));
        assert_eq!(poisson(2.0, &[]).map(|t| t.shape().to_vec()), Ok(vec![1]));
        assert_eq!(uniform(0.0, 1.0, &[4]).map(|t| t.shape().to_vec()), Ok(vec![4]));
    }

    #[test]
    fn a_matrix_is_the_shape_its_function_needs() {
        let v = CrowTensor::from_vec(vec![1.0, 2.0], vec![2]);
        let rect = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let sq = CrowTensor::from_vec(vec![4.0, 2.0, 2.0, 3.0], vec![2, 2]);
        assert_eq!(det(&v).map(|_| ()), Err("det: expected a matrix (2D), got a 1D tensor".to_string()));
        assert_eq!(inv(&rect).map(|_| ()), Err("inv: the matrix must be square, got 2×3".to_string()));
        assert!(det(&sq).is_ok());
        assert_eq!(dot(&v, &CrowTensor::from_vec(vec![1.0], vec![1])).map(|_| ()), Err("dot: the vectors must be one length, got 2 and 1".to_string()));
        assert_eq!(svd(&rect).map(|parts| parts.len()), Ok(3));
        assert_eq!(rank(&rect), Ok(2));
    }

    /// A matrix that is not positive definite is cholesky's reason: it
    /// panicked both modes.
    #[test]
    fn a_decomposition_that_fails_says_why() {
        let not_pd = CrowTensor::from_vec(vec![1.0, 2.0, 2.0, 1.0], vec![2, 2]);
        assert_eq!(cholesky(&not_pd).map(|_| ()), Err("cholesky: the matrix is not positive definite".to_string()));
        let empty = CrowTensor::zeros(vec![0, 0]);
        assert_eq!(pinv(&empty).map(|t| t.shape().to_vec()), Ok(vec![0, 0]));
    }

    #[test]
    fn an_axis_a_shape_or_a_length_is_checked() {
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        assert_eq!(sum_axis(&m, 1).map(|t| t.to_vec()), Ok(vec![3.0, 7.0]));
        assert_eq!(sum_axis(&m, 2).map(|_| ()), Err("sum: axis 2 is out of range for a 2D tensor".to_string()));
        assert_eq!(mean_axis(&m, -1).map(|_| ()), Err("mean: axis -1 is out of range for a 2D tensor".to_string()));
        assert_eq!(reshape(&m, &[4]).map(|t| t.shape().to_vec()), Ok(vec![4]));
        assert_eq!(reshape(&m, &[3]).map(|_| ()), Err("reshape: 4 values cannot fill shape [3] (3 values)".to_string()));
        let v = CrowTensor::from_vec(vec![1.0, 2.0], vec![2]);
        assert_eq!(transpose(&v).map(|_| ()), Err("transpose: needs at least 2 dimensions, got 1".to_string()));
        assert!(where_(&v, &v, &m).is_err());
        assert!(atan2(&v, &CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3])).is_err());
    }

    /// A number's rule is the tensor's: sign of zero is 0 in both.
    #[test]
    fn a_number_and_a_tensor_share_one_rule() {
        assert_eq!(sign_n(0.0), 0.0);
        assert_eq!(sign_t(&CrowTensor::from_vec(vec![0.0, -2.0], vec![2])).to_vec(), vec![0.0, -1.0]);
        assert_eq!(exp_n(0.0), 1.0);
        assert_eq!(ln_t(&CrowTensor::from_vec(vec![1.0], vec![1])).to_vec(), vec![0.0]);
    }

    #[test]
    fn a_rank_a_window_or_a_count_is_checked() {
        let m = CrowTensor::zeros(vec![2, 2]);
        let v = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![4]);
        assert_eq!(fft(&m).map(|_| ()), Err("fft: expected a 1D tensor, got 2D".to_string()));
        assert_eq!(fft(&v).map(|p| p.len()), Ok(2));
        assert_eq!(stft(&v, 2, 0).map(|_| ()), Err("stft: the window and the hop must be at least 1, got 2 and 0".to_string()));
        assert_eq!(choice(&v, 9).map(|_| ()), Err("choice: cannot draw 9 values from 4".to_string()));
        assert_eq!(real(&[v.clone()]).map(|_| ()), Err("real: expected a complex value [real, imag], got 1 parts".to_string()));
        assert_eq!(real(&complex(3.0, 4.0)).map(|t| t.to_vec()), Ok(vec![3.0]));
        assert_eq!(magnitude(&complex(3.0, 4.0)).map(|t| t.to_vec()), Ok(vec![5.0]));
        assert!(modulo(&v, &CrowTensor::from_vec(vec![2.0, 3.0], vec![2])).is_err());
    }

    #[test]
    fn a_sparse_entry_a_stack_or_a_system_is_checked() {
        let t = |v: Vec<f64>| CrowTensor::from_vec(v.clone(), vec![v.len()]);
        assert!(sparse_coo(&t(vec![0.0, 1.0]), &t(vec![1.0, 0.0]), &t(vec![5.0, 6.0]), &t(vec![2.0, 2.0])).is_ok());
        assert_eq!(sparse_coo(&t(vec![3.0]), &t(vec![0.0]), &t(vec![1.0]), &t(vec![2.0, 2.0])).map(|_| ()), Err("sparse: the entry (3, 0) is outside a 2×2 matrix".to_string()));
        assert_eq!(sparse_coo(&t(vec![0.5]), &t(vec![0.0]), &t(vec![1.0]), &t(vec![2.0, 2.0])).map(|_| ()), Err("sparse: 0.5 is not a whole number of 0 or more".to_string()));
        assert_eq!(stack(&[]).map(|_| ()), Err("stack: needs at least one tensor".to_string()));
        assert!(stack(&[t(vec![1.0]), t(vec![1.0, 2.0])]).is_err());
        assert_eq!(stack(&[t(vec![1.0, 2.0]), t(vec![3.0, 4.0])]).map(|m| m.shape().to_vec()), Ok(vec![2, 2]));
        let a = CrowTensor::from_vec(vec![2.0, 0.0, 0.0, 4.0], vec![2, 2]);
        assert_eq!(solve(&a, &t(vec![2.0, 8.0])).map(|x| x.to_vec()), Ok(vec![1.0, 2.0]));
        assert!(solve(&a, &t(vec![1.0, 2.0, 3.0])).is_err());
    }

    /// `solve` of a sparse matrix answers `b`'s own shape, as a dense
    /// matrix's does: a vector had come back a matrix of one column, which
    /// a read of a number stopped on and `+` of a vector made a square of.
    #[test]
    fn a_sparse_system_answers_its_right_sides_shape() {
        let s = sparse(&CrowTensor::from_vec(vec![2.0, 1.0, 1.0, 3.0], vec![2, 2])).expect("a matrix");
        let x = solve_sparse(&s, &CrowTensor::from_vec(vec![3.0, 5.0], vec![2])).expect("solved");
        assert_eq!(x.shape(), &[2]);
        let v = x.to_vec();
        assert!((v[0] - 0.8).abs() < 1e-12 && (v[1] - 1.4).abs() < 1e-12, "{:?}", v);
        let m = solve_sparse(&s, &CrowTensor::from_vec(vec![3.0, 5.0], vec![2, 1])).expect("solved");
        assert_eq!(m.shape(), &[2, 1]);
    }

    /// A sparse matrix whose every cell is past what a value holds has no
    /// dense form: `dense` and `solve` say so before anything is made.
    #[test]
    fn a_sparse_matrix_too_large_has_no_dense_form() {
        let n = 1i64 << 19;
        let last = CrowTensor::from_vec(vec![(n - 1) as f64], vec![1]);
        let s = sparse_coo(&last, &last, &last, &CrowTensor::from_vec(vec![n as f64, n as f64], vec![2])).expect("one entry");
        let refused = dense(&s).map(|t| t.shape().to_vec());
        assert_eq!(refused, Err(format!("dense: a size too large to hold ({} items; at most {})", 1u64 << 38, crate::stops::MOST)));
        assert!(solve_sparse(&s, &CrowTensor::zeros(vec![n as usize])).is_err_and(|e| e.starts_with("solve: a size too large to hold")));
        let small = sparse_coo(&CrowTensor::from_vec(vec![1.0], vec![1]), &CrowTensor::from_vec(vec![0.0], vec![1]), &CrowTensor::from_vec(vec![7.0], vec![1]), &CrowTensor::from_vec(vec![2.0, 3.0], vec![2])).expect("one entry");
        assert_eq!(dense(&small).map(|t| (t.shape().to_vec(), t.to_vec())), Ok((vec![2, 3], vec![0.0, 0.0, 0.0, 7.0, 0.0, 0.0])));
    }

    /// `where` answers the shape its three broadcast to, the shape the
    /// program is compiled with: a mask of no rows does not hold how long
    /// they would be, so the tensors say.
    #[test]
    fn where_answers_the_shape_its_three_meet_in() {
        let t = |shape: &[usize]| CrowTensor::from_vec((0..shape.iter().product::<usize>()).map(|i| i as f64).collect(), shape.to_vec());
        let shape = |c: &[usize], a: &[usize], b: &[usize]| where_(&t(c), &t(a), &t(b)).map(|r| r.shape().to_vec());
        assert_eq!(shape(&[0, 0], &[0, 3], &[0, 3]), Ok(vec![0, 3]));
        assert_eq!(shape(&[0], &[0, 3], &[0, 3]), Ok(vec![0, 3]));
        assert_eq!(shape(&[2, 0], &[2, 0, 5], &[2, 0, 5]), Ok(vec![2, 0, 5]));
        assert_eq!(shape(&[2, 3], &[2, 3], &[2, 3]), Ok(vec![2, 3]));
        assert_eq!(shape(&[3], &[1, 3], &[1, 3]), Ok(vec![1, 3]));
        assert_eq!(shape(&[4], &[2, 2], &[2, 2]), Ok(vec![4]));
        assert_eq!(shape(&[3, 1], &[3], &[3]), Ok(vec![3, 1]));
        assert_eq!(shape(&[3], &[2], &[3]), Err("where: cond, a and b must be one length, got 3, 2 and 3".to_string()));
    }

    #[test]
    fn a_diagonal_needs_one_or_two_dimensions() {
        assert!(diag(&CrowTensor::zeros(vec![2, 2, 2])).is_err());
        assert_eq!(diag(&CrowTensor::from_vec(vec![1.0, 2.0], vec![2])).map(|t| t.shape().to_vec()), Ok(vec![2, 2]));
    }

    /// A one-hot row per target; a target that is no class is the reason.
    #[test]
    fn a_onehot_row_per_target() {
        let t = CrowTensor::from_vec(vec![0.0, 2.0, 1.0], vec![3]);
        assert_eq!(onehot(&t, 3).map(|m| (m.shape().to_vec(), m.to_vec())), Ok((vec![3, 3], vec![1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0])));
        assert_eq!(onehot(&t, 2).map(|_| ()), Err("onehot: 2 is not a class of 2 (0 to 1)".to_string()));
        assert_eq!(onehot(&CrowTensor::from_vec(vec![0.5], vec![1]), 2).map(|_| ()), Err("onehot: 0.5 is not a class of 2 (0 to 1)".to_string()));
        assert_eq!(onehot(&CrowTensor::from_vec(vec![-1.0], vec![1]), 2).map(|_| ()), Err("onehot: -1 is not a class of 2 (0 to 1)".to_string()));
        assert_eq!(onehot(&t, 0).map(|_| ()), Err("onehot: the count of classes is 1 or more (got 0)".to_string()));
        assert_eq!(onehot(&CrowTensor::zeros(vec![2, 2]), 2).map(|_| ()), Err("onehot: the targets are a vector, got 2 dimensions".to_string()));
    }
}
