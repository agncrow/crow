# math: every builtin's signature

After `use math`. Tensors, element-wise math, reductions, linear algebra, random numbers, signal processing, sparse arrays, and numeric loading.

## Tensor Creation

- `zeros[d1, d2, ...]` (sizes…) → tensor. Tensor of zeros with given shape.
- `ones[d1, d2, ...]` (sizes…) → tensor. Tensor of ones with given shape.
- `full[d1, d2, ..., value]` (sizes…, number) → tensor. Tensor filled with `value` (last arg).
- `eye[n]` (int) → tensor. n×n identity matrix.
- `onehot[targets, classes]` (tensor, int) → tensor. A row per target, 1 in its class's column and 0 elsewhere.
- `diag[tensor]` (tensor) → tensor. Extract diagonal from a 2D tensor.
- `linspace[start, end, n]` (number, number, int) → tensor. `n` evenly spaced values from `start` to `end`.
- `arange[start, end, step]` (number, number, number) → tensor. Values from `start` to `end` by `step`.
- `randn[d1, d2, ...]` (sizes…) → tensor. Normal random values (mean=0, std=1).
- `tensor[array]` (frame|tensor) → tensor. Convert an array to a tensor.

## Element-wise Operations

- `exp[t]` (decimal) → decimal; (number) → number; (tensor) → tensor, can fail with 'math'. Element-wise exponential.
- `ln[t]` (decimal) → decimal; (number) → number; (tensor) → tensor, can fail with 'math'. Element-wise natural log.
- `log2[t]` (number) → number; (tensor) → tensor. Element-wise base-2 logarithm.
- `log10[t]` (number) → number; (tensor) → tensor. Element-wise base-10 logarithm.
- `log1p[t]` (number) → number; (tensor) → tensor. Element-wise ln(1 + x), whole.
- `expm1[t]` (number) → number; (tensor) → tensor. Element-wise exp(x) − 1, whole.
- `sqrt[t]` (tensor) → tensor. Element-wise square root.
- `abs[t]` (tensor) → tensor. Element-wise absolute value.
- `sign[t]` (number) → number; (tensor) → tensor. Element-wise sign (-1, 0, or 1).
- `floor[t]` (tensor) → tensor. Element-wise floor.
- `ceil[t]` (tensor) → tensor. Element-wise ceiling.
- `round[t]` (tensor) → tensor. Element-wise round to nearest.
- `clip[t, lo, hi]` (tensor, number, number) → tensor. Clamp values to [lo, hi].
- `mod[t, divisor]` (tensor, tensor) or (tensor, number) → tensor. Element-wise modulo.
- `sin[t]` (decimal) → decimal; (number) → number; (tensor) → tensor, can fail with 'math'. Element-wise sine.
- `cos[t]` (decimal) → decimal; (number) → number; (tensor) → tensor, can fail with 'math'. Element-wise cosine.
- `tan[t]` (decimal) → decimal; (number) → number; (tensor) → tensor, can fail with 'math'. Element-wise tangent.
- `asin[t]` (number) → number; (tensor) → tensor. Element-wise arcsine.
- `acos[t]` (number) → number; (tensor) → tensor. Element-wise arccosine.
- `atan[t]` (decimal) → decimal; (number) → number; (tensor) → tensor, can fail with 'math'. Element-wise arctangent.
- `atan2[y, x]` (number, number) → number; (tensor, tensor) → tensor. Two-argument arctangent: of two numbers a number, of tensors element by element.
- `sinh[t]` (number) → number; (tensor) → tensor. Element-wise hyperbolic sine.
- `cosh[t]` (number) → number; (tensor) → tensor. Element-wise hyperbolic cosine.
- `tanh[t]` (number) → number; (tensor) → tensor. Element-wise hyperbolic tangent.

## Reductions

- `sum[t]` (tensor) → number; (tensor, axis = int) → tensor. Sum of all elements (float), added as numpy adds them.
- `mean[t]` (tensor) → number; (tensor, axis = int) → tensor. Mean of all elements (float).
- `min[t]` (tensor) → number; (tensor, axis = int) → tensor. Minimum element (float): NaN where the tensor holds one, as numpy's and IEEE 754's `minimum` answer and as `sum` carries one.
- `max[t]` (tensor) → number; (tensor, axis = int) → tensor. Maximum element (float): NaN where the tensor holds one.
- `prod[t]` (tensor) → number; (tensor, axis = int) → tensor. Product of all elements (float).
- `argmax[t]` (tensor) → int. Index of maximum element (int).
- `argmin[t]` (tensor) → int. Index of minimum element (int).

## Sorting & Selection

- `argsort[t]` (tensor) → list of ints. The indices that would sort the numbers, ascending.
- `topk[t, k]` (tensor, int) → tensor. Top k largest values, sorted descending (NumArray).
- `unique[t]` (tensor) → tensor. Unique values, sorted (NumArray).
- `where[cond, a, b]` (tensor, tensor, tensor) → tensor. Element-wise: a where cond≠0, else b (NumArray).

## Cumulative Ops

- `cumsum[t]` (tensor) → tensor. Cumulative sum (NumArray, same shape).
- `cumprod[t]` (tensor) → tensor. Cumulative product (NumArray, same shape).

## Combining Ops

- `stack[tensors]` (list of tensors|tensor) → tensor; options `axis = int`. Stack tensors along new axis 0 (NumArray).
- `stack[tensors, axis]` (list of tensors, int) or (tensor, int) → tensor. Stack tensors along new axis (NumArray).

## Shape Operations

- `reshape[t, d1, d2, ...]` (tensor, sizes…) → tensor. Reshape to new dimensions.
- `flatten[t]` (tensor) → tensor. Flatten to 1D.
- `transpose[t]` (tensor) → tensor. Transpose (swap last two axes).

## Linear Algebra

- `a * b` Matrix multiplication (use `*` operator), over the last two axes.
- `solve[a, b]` (sparse matrix, tensor) or (tensor, tensor) → tensor. Solve linear system Ax = b.
- `inv[a]` (tensor) → tensor. Matrix inverse.
- `det[a]` (tensor) → number. Determinant (returns float).
- `svd[a]` (tensor) → list of tensors. SVD → returns [U, S, Vt].
- `qr[a]` (tensor) → list of tensors. QR decomposition → returns [Q, R], the reduced one (numpy's and PyTorch's).
- `cholesky[a]` (tensor) → tensor. Cholesky (L*L^T) for symmetric positive-definite.
- `eigen[a]` (tensor) → list of tensors. Eigenvalues → returns [real, imag].
- `norm[x]` (tensor) → number. L2 (Euclidean) norm (returns float).
- `norm[x, p]` (tensor, number) → number. Lp norm (p=1 for L1, inf for L∞).
- `dot[a, b]` (tensor, tensor) → number. Vector dot product (inner product, returns float).
- `pinv[a]` (tensor) → tensor. Moore-Penrose pseudo-inverse.
- `lstsq[a, b]` (tensor, tensor) → tensor. Least-squares solve: minimize ‖Ax − b‖².
- `triu[a]` (tensor) → tensor. Upper triangular part of matrix.
- `tril[a]` (tensor) → tensor. Lower triangular part of matrix.
- `rank[a]` (tensor) → int. Matrix rank (count of singular values above tolerance).
- `cond[a]` (tensor) → number. Condition number (largest singular value / smallest).

## Random & Distributions

- `seed[n]` (int) → nothing. Set the program's RNG seed.
- `randn[d1, d2, ...]` (sizes…) → tensor. Standard normal (mean=0, std=1).
- `normal[mean, std, d1, d2, ...]` (number, number, sizes…) → tensor. Normal with custom mean/std.
- `uniform[low, high, d1, d2, ...]` (number, number, sizes…) → tensor. Uniform in [low, high): `uniform[0.0, 1.0, 2, 3]` is a 2×3 tensor of values in [0, 1).
- `poisson[lambda, d1, d2, ...]` (number, sizes…) → tensor. Poisson distribution.
- `bernoulli[p, d1, d2, ...]` (number, sizes…) → tensor. Bernoulli (0.0 or 1.0).
- `gamma_dist[alpha, beta, d1, ...]` (number, number, sizes…) → tensor. Gamma distribution of shape α and rate β.
- `beta_dist[alpha, beta, d1, ...]` (number, number, sizes…) → tensor. Beta distribution.
- `exponential[lambda, d1, ...]` (number, sizes…) → tensor. Exponential distribution.
- `shuffle[x]` (tensor) → tensor. Random permutation of tensor elements.
- `choice[x, n]` (tensor, int) → tensor. Random sample of n elements (no replacement).
- `permutation[n]` (int) → tensor. Random permutation of 0..n.

## Signal Processing

- `fft[x]` (tensor) → list of tensors. 1D FFT → returns [real, imag] tensors.
- `ifft[real, imag]` (tensor, tensor) → tensor. Inverse 1D FFT → returns real tensor.
- `fft2[m]` (tensor) → list of tensors. 2D FFT → returns [real, imag] tensors.
- `conv[a, b]` (tensor, tensor) → tensor. 1D convolution (full), length = len(a)+len(b)-1.
- `conv2d[a, b]` (tensor, tensor) → tensor. 2D convolution (full); an empty signal or kernel stops the program, as `conv`'s does.
- `hamming[n]` (int) → tensor. Hamming window of length n.
- `hanning[n]` (int) → tensor. Hanning (Hann) window of length n.
- `stft[x, window_size, hop_size]` (tensor, int, int) → list of tensors. Short-Time Fourier Transform → [real, imag] 2D tensors [frames × window_size].
- `spectrogram[x, window_size, hop_size]` (tensor, int, int) → tensor. Power spectrogram (magnitude² of STFT) → 2D tensor.
- `lowpass[x, cutoff_hz, sample_rate]` (tensor, number, number) → tensor. FFT-based lowpass filter.
- `highpass[x, cutoff_hz, sample_rate]` (tensor, number, number) → tensor. FFT-based highpass filter.
- `bandpass[x, low_hz, high_hz, sample_rate]` (tensor, number, number, number) → tensor. FFT-based bandpass filter.

## Special Functions

- `gamma[x]` (tensor) → tensor. Gamma function Γ(x), element-wise.
- `erf[x]` (number) → number; (tensor) → tensor. Error function erf(x), of a number or element-wise over a tensor (it had taken a tensor only).
- `fma[a, b, c]` (number, number, number) → number. a × b + c rounded once: the fused multiply-add a compiled loop accumulates with (pandas's rolling kernels, scikit-learn's row norms, scipy's sparse products), so a sum held to one of them runs with it.
- `bessel[x, n]` (tensor, int) → tensor. Bessel function J_n(x), element-wise.
- `factorial[x]` (tensor) → tensor. Factorial x! = Γ(x+1), element-wise.
- `choose[n, k]` (tensor, tensor) → tensor. Binomial coefficient C(n,k), element-wise.

## Complex Numbers

- `complex[re, im]` (number, number) → list of tensors. Create complex value → [real, imag].
- `real[c]` (list of tensors) → tensor. Extract real part tensor.
- `imag[c]` (list of tensors) → tensor. Extract imaginary part tensor.
- `magnitude[c]` (list of tensors) → tensor. Magnitude |c| = sqrt(re² + im²).
- `phase[c]` (list of tensors) → tensor. Phase angle = atan2(im, re).
- `conjugate[c]` (list of tensors) → list of tensors. Complex conjugate → [re, -im].

## Sparse Arrays

- `sparse[dense_array]` (tensor) → sparse matrix. Convert dense 2D array to sparse.
- `sparse[rows, cols, vals, shape]` (tensor, tensor, tensor, tensor) → sparse matrix. Create sparse from COO triplets (row indices, column indices, values, [nrows, ncols]).
- `dense[s]` (sparse matrix|tensor) → tensor. Convert sparse matrix back to dense array.
- `nnz[s]` (sparse matrix) → int. Number of stored non-zero entries.
- `spmv[s, v]` (sparse matrix, tensor) → tensor. Sparse matrix × dense vector (the same product as `s * v`).
- `s * v` Sparse × dense matmul (vector or matrix).
- `s + s2` Sparse + sparse addition.
- `solve[s, b]` (sparse matrix, tensor) or (tensor, tensor) → tensor. Solve sparse linear system s·x = b.

## Data Loading

- `load[path]` (text) → tensor, can fail with 'load'; options `headers = map[]`, `query = map[]`, `timeout = 0.0`. Load a table of numbers directly into a 2D tensor.

## Constants

- `pi` π = 3.14159...
- `e` Euler's number e = 2.71828...
- `inf` Positive infinity.
- `nan` Not a number.

## Properties

- `.shape` Array of dimension sizes.
- `.len` Its length, as `len[t]` gives it.
- `.dtype` Data type (`'float'`).
- `.device` Where the tensor lives (`'cpu'` or `'gpu'`).
- `.grad` Gradient status (`'none'` if no gradient).

Generated by `crow test --docs --write` from the compiler's tables and the language specification. Edit those, not this page.
