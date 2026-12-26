use std::sync::Arc;

use rand::RngExt;
use rand_distr::Distribution;

use crate::gpu::{self, GpuBuffer, GpuContext};
use crate::rng;

/// Chunked sum with 4 accumulators for SIMD auto-vectorization.
#[inline]
/// The sum as numpy adds it (`pairwise_sum` in its reduction loops): a
/// run of fewer than 8 added in order, a block of up to 128 in 8 lanes
/// then folded as a tree, a longer run halved (at a multiple of 8) and
/// each half summed the same way. The error grows as log n where a
/// running total's grows as n, and `sum[x]` is `numpy.sum(x)` to the last
/// digit (the four-lane total it replaced differed in the last bits).
fn chunked_sum(data: &[f64]) -> f64 {
    const BLOCK: usize = 128;
    let n = data.len();
    if n < 8 {
        let mut total = 0.0;
        for &v in data {
            total += v;
        }
        total
    } else if n <= BLOCK {
        let mut r = [data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7]];
        let mut i = 8;
        while i + 8 <= n {
            for (lane, acc) in r.iter_mut().enumerate() {
                *acc += data[i + lane];
            }
            i += 8;
        }
        let mut total = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        for &v in &data[i..] {
            total += v;
        }
        total
    } else {
        let half = (n / 2) - (n / 2) % 8;
        chunked_sum(&data[..half]) + chunked_sum(&data[half..])
    }
}

/// Chunked reduction with 4 accumulators for SIMD auto-vectorization.
#[inline]
/// The larger of two numbers, NaN where either is (IEEE 754's `maximum`):
/// f64's own `max` answers the other, and a NaN a tensor held had vanished
/// from its `max` while its `sum` carried it.
pub fn nan_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

/// The smaller of two numbers, NaN where either is (IEEE 754's `minimum`).
pub fn nan_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

/// Whether `x` takes the place of `best`, the largest so far: a larger
/// number, or the first NaN, which is what `nan_max` answers.
pub(crate) fn larger(x: f64, best: f64) -> bool {
    x > best || (x.is_nan() && !best.is_nan())
}

/// The same for the smallest so far.
pub(crate) fn smaller(x: f64, best: f64) -> bool {
    x < best || (x.is_nan() && !best.is_nan())
}

fn chunked_reduce(data: &[f64], init: f64, f: impl Fn(f64, f64) -> f64) -> f64 {
    let chunks = data.chunks_exact(4);
    let remainder = chunks.remainder();
    let mut acc = [init; 4];
    for chunk in chunks {
        acc[0] = f(acc[0], chunk[0]);
        acc[1] = f(acc[1], chunk[1]);
        acc[2] = f(acc[2], chunk[2]);
        acc[3] = f(acc[3], chunk[3]);
    }
    let mut result = f(f(acc[0], acc[1]), f(acc[2], acc[3]));
    for &v in remainder {
        result = f(result, v);
    }
    result
}

/// Storage backend for tensor data.
#[derive(Debug)]
pub enum TensorStorage {
    /// Contiguous f64 data on CPU.
    Cpu(Vec<f64>),
    /// f32 data on GPU via wgpu.
    Gpu(GpuBuffer),
}

/// A multidimensional numeric array with zero-copy views.
///
/// Data is immutable and reference-counted via `Arc`. Transpose and slice
/// create new `CrowTensor` values that share the same underlying storage
/// with different shape/strides/offset. Arithmetic operations always
/// produce a new tensor with new storage.
#[derive(Debug, Clone)]
pub struct CrowTensor {
    data: Arc<TensorStorage>,
    shape: Vec<usize>,
    strides: Vec<usize>,
    offset: usize,
}

/// A vector of no numbers: what a place holds while the tensor it held is
/// taken out to grow where it lies (`std::mem::take` of a record's field
/// or a list's item, written back with the answer).
impl Default for CrowTensor {
    fn default() -> Self {
        CrowTensor::from_vec(Vec::new(), vec![0])
    }
}

/// A tensor crosses a serialized boundary — reactive state, a JSON
/// response — as its shape and its values in row-major order; it is read
/// back from that, or from a list of numbers (a vector) or a list of equal
/// rows (a matrix), as the interpreter writes one.
impl serde::Serialize for CrowTensor {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("CrowTensor", 2)?;
        st.serialize_field("shape", self.shape())?;
        st.serialize_field("data", &self.to_vec())?;
        st.end()
    }
}

impl<'de> serde::Deserialize<'de> for CrowTensor {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Shaped { shape: Vec<usize>, data: Vec<f64> },
            Vector(Vec<f64>),
            Rows(Vec<Vec<f64>>),
        }
        match Wire::deserialize(d)? {
            Wire::Shaped { shape, data } => {
                if data.len() != CrowTensor::numel(&shape) {
                    return Err(serde::de::Error::custom("tensor shape does not match its data"));
                }
                Ok(CrowTensor::from_vec(data, shape))
            }
            Wire::Vector(data) => {
                let n = data.len();
                Ok(CrowTensor::from_vec(data, vec![n]))
            }
            Wire::Rows(rows) => {
                let cols = rows.first().map_or(0, |r| r.len());
                if rows.iter().any(|r| r.len() != cols) {
                    return Err(serde::de::Error::custom("a tensor's rows are not the same length"));
                }
                let n = rows.len();
                Ok(CrowTensor::from_vec(rows.into_iter().flatten().collect(), vec![n, cols]))
            }
        }
    }
}

/// The fields a program reads of a tensor (`t.shape`, `.dtype`, `.device`,
/// `.grad`), which the compiler holds a field read to; each backend answers
/// them.
pub const FIELDS: &[&str] = &["shape", "dtype", "device", "grad"];

impl CrowTensor {
    // ── Helpers ──────────────────────────────────────────────────────

    /// Compute row-major (C-order) strides for a given shape.
    pub fn row_major_strides(shape: &[usize]) -> Vec<usize> {
        let mut strides = vec![1; shape.len()];
        for i in (0..shape.len().saturating_sub(1)).rev() {
            strides[i] = strides[i + 1] * shape[i + 1];
        }
        strides
    }

    /// Total number of elements described by the shape.
    pub fn numel(shape: &[usize]) -> usize {
        shape.iter().product()
    }

    // ── Accessors ───────────────────────────────────────────────────

    /// Shape of the tensor.
    pub fn shape(&self) -> &[usize] {
        &self.shape
    }

    /// Strides of the tensor.
    pub fn strides(&self) -> &[usize] {
        &self.strides
    }

    /// Number of dimensions.
    pub fn ndim(&self) -> usize {
        self.shape.len()
    }

    /// Total number of elements.
    pub fn len(&self) -> usize {
        Self::numel(&self.shape)
    }

    /// Whether the tensor has zero elements.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the data is contiguous in row-major order.
    pub fn is_contiguous(&self) -> bool {
        // `strides == row_major_strides(shape)`, compared without building
        // the second (every element read had allocated it)
        if self.strides.len() != self.shape.len() {
            return false;
        }
        let mut expected = 1usize;
        for d in (0..self.shape.len()).rev() {
            if self.strides[d] != expected {
                return false;
            }
            expected *= self.shape[d];
        }
        true
    }

    /// A vector's number at `i` read straight from its storage, when it is a
    /// plain one — one axis, contiguous, on the CPU — and `i` is in range;
    /// `None` sends the read the general way (a negative index, a view, a
    /// GPU tensor, a matrix).
    #[inline(always)]
    pub fn number_fast(&self, i: i64) -> Option<f64> {
        if self.shape.len() == 1
            && self.strides.first() == Some(&1)
            && (i as u64) < (self.shape[0] as u64)
            && let TensorStorage::Cpu(d) = self.data.as_ref()
        {
            return d.get(self.offset + i as usize).copied();
        }
        None
    }

    /// A vector's number at `i` written straight into its storage, when it
    /// is a plain one (one axis, contiguous, on the CPU), `i` is in range and
    /// no other tensor shares the storage — one uniqueness check, no shape
    /// arithmetic; false sends the write the general way.
    #[inline(always)]
    pub fn set_fast(&mut self, i: i64, v: f64) -> bool {
        if self.shape.len() == 1 && self.strides.first() == Some(&1) && (i as u64) < (self.shape[0] as u64) {
            let at = self.offset + i as usize;
            if let Some(TensorStorage::Cpu(d)) = Arc::get_mut(&mut self.data)
                && let Some(slot) = d.get_mut(at)
            {
                *slot = v;
                return true;
            }
        }
        false
    }

    /// The number at a flat (row-major) index written in place. Another
    /// tensor sharing the storage never sees it: a shared, strided or GPU
    /// tensor is first made a contiguous one of its own (once — the writes
    /// after it are in place). Writing had copied the whole tensor each time.
    pub fn set_flat(&mut self, flat_idx: usize, v: f64) {
        let in_place = self.is_contiguous() && matches!(self.data.as_ref(), TensorStorage::Cpu(_)) && Arc::get_mut(&mut self.data).is_some();
        if !in_place {
            *self = CrowTensor::from_vec(self.to_vec(), self.shape.clone());
        }
        let at = self.offset + flat_idx;
        if let Some(TensorStorage::Cpu(d)) = Arc::get_mut(&mut self.data)
            && let Some(slot) = d.get_mut(at)
        {
            *slot = v;
        }
    }

    /// `numbers` added to the run of this tensor's numbers that begins at the
    /// flat (row-major) index `at`, where they lie: true when the tensor is
    /// a contiguous one on the CPU whose storage nothing else holds and the
    /// run fits, false (and nothing written) otherwise. A slice's gradient
    /// is added into the gradient of what was sliced this way, where a
    /// vector of zeros as long as the whole had been made for every slice.
    pub fn add_run(&mut self, at: usize, numbers: &[f64]) -> bool {
        if !self.is_contiguous() || at + numbers.len() > self.len() {
            return false;
        }
        let from = self.offset + at;
        let Some(TensorStorage::Cpu(d)) = Arc::get_mut(&mut self.data) else { return false };
        let Some(run) = d.get_mut(from..from + numbers.len()) else { return false };
        for (cell, x) in run.iter_mut().zip(numbers) {
            *cell += x;
        }
        true
    }

    /// The tensor's data on the CPU: its own storage, or a copy downloaded
    /// from the GPU. An operation with no shader reads a GPU tensor this
    /// way (`t[0]`, a broadcast, `diag` of a GPU matrix panicked).
    fn cpu_data(&self) -> std::borrow::Cow<'_, [f64]> {
        match self.data.as_ref() {
            TensorStorage::Cpu(v) => std::borrow::Cow::Borrowed(v),
            TensorStorage::Gpu(buf) => match crate::gpu::GpuContext::get() {
                Some(ctx) => std::borrow::Cow::Owned(buf.to_f64(ctx)),
                None => crate::stops::halt(0, "the GPU holding a tensor went away"),
            },
        }
    }

    /// The tensor's data, offset and strides, as a fused chain reads its
    /// elements in place (crate::fused).
    pub(crate) fn strided(&self) -> (std::borrow::Cow<'_, [f64]>, usize, &[usize]) {
        (self.cpu_data(), self.offset, &self.strides)
    }

    /// Transfer tensor data from GPU to CPU.
    /// If already on CPU, returns self (no-op).
    pub fn to_cpu(&self) -> CrowTensor {
        match self.data.as_ref() {
            TensorStorage::Cpu(_) => self.clone(),
            TensorStorage::Gpu(gpu_buf) => {
                // a tensor on the GPU was put there through its context, which
                // lives as long as the process: without it the machine failed
                let Some(ctx) = crate::gpu::GpuContext::get() else {
                    crate::stops::halt(0, "the GPU holding a tensor went away");
                };
                // (the view's own offset and strides read the storage: a
                // slice or a transpose of a tensor on the GPU had been read
                // as the storage itself — `transpose[m]` as `m`; only the
                // run the view reads comes back, where the whole buffer had
                // for every slice of a parameter vector)
                if self.is_empty() {
                    return CrowTensor::from_vec(Vec::new(), self.shape.clone());
                }
                let span = self.extent();
                let data: Vec<f64> = gpu_buf.read(ctx, self.offset, span).iter().map(|&x| f64::from(x)).collect();
                CrowTensor {
                    data: Arc::new(TensorStorage::Cpu(data)),
                    shape: self.shape.clone(),
                    strides: self.strides.clone(),
                    offset: 0,
                }
            }
        }
    }

    /// Transfer tensor data from CPU to GPU.
    /// If already on GPU, returns self (no-op); with no GPU on the machine
    /// the tensor stays on the CPU (spec, GPU Support: placed on the GPU
    /// "when a GPU is available").
    pub fn to_gpu(&self) -> CrowTensor {
        match self.data.as_ref() {
            TensorStorage::Gpu(_) => self.clone(),
            TensorStorage::Cpu(_) => {
                // (an empty tensor has no numbers to compute on, and stays
                // here: one put on the GPU could not be read back, since
                // wgpu maps no empty slice — parity 520)
                if self.is_empty() {
                    return self.clone();
                }
                let Some(ctx) = crate::gpu::GpuContext::get() else {
                    return self.clone();
                };
                let cpu_data = self.to_vec(); // contiguous row-major
                let gpu_buf = GpuBuffer::from_f64(ctx, &cpu_data);
                CrowTensor {
                    data: Arc::new(TensorStorage::Gpu(gpu_buf)),
                    shape: self.shape.clone(),
                    strides: Self::row_major_strides(&self.shape),
                    offset: 0,
                }
            }
        }
    }

    /// Check if tensor is on GPU.
    pub fn is_gpu(&self) -> bool {
        matches!(self.data.as_ref(), TensorStorage::Gpu(_))
    }

    /// If GPU mode is enabled, move tensor to GPU. Otherwise return self.
    pub fn maybe_to_gpu(self) -> CrowTensor {
        if gpu::is_gpu_enabled() && !self.is_gpu() {
            if GpuContext::get().is_some() {
                return self.to_gpu();
            }
        }
        self
    }

    /// The numbers from the view's first to its last in the storage: as
    /// many as a read of the view must bring back.
    fn extent(&self) -> usize {
        if self.is_empty() {
            return 0;
        }
        1 + self.shape.iter().zip(&self.strides).map(|(n, s)| n.saturating_sub(1) * s).sum::<usize>()
    }

    /// A scalar the GPU can take beside a tensor: one an f32 holds (an
    /// infinity, or a number past f32's range, stays off the GPU, as a
    /// tensor holding one would round it there).
    fn scalar_fits(s: f64) -> bool {
        (s as f32).is_finite()
    }

    /// The GPU, when this tensor lies there (an operation meeting it runs
    /// there too).
    fn gpu_here(&self) -> Option<(&'static GpuContext, &GpuBuffer)> {
        match self.data.as_ref() {
            TensorStorage::Gpu(buf) => GpuContext::get().map(|ctx| (ctx, buf)),
            TensorStorage::Cpu(_) => None,
        }
    }

    /// The GPU, when any of the operands lies there.
    fn gpu_of(operands: &[&CrowTensor]) -> Option<&'static GpuContext> {
        if operands.iter().any(|t| t.is_gpu()) { GpuContext::get() } else { None }
    }

    /// This tensor's numbers on the GPU, as a kernel reads them over an
    /// answer of `shape`: its own buffer through its offset and strides
    /// where it lies there, its numbers uploaded where it lies on the CPU
    /// (an operand on the CPU met beside one on the GPU is brought to it,
    /// as an operation's answer stays where its operands are) — broadcast,
    /// a dimension it lacks or holds once read with a stride of 0.
    fn on_gpu_over(&self, ctx: &GpuContext, shape: &[usize]) -> Option<(Held<'_>, gpu::Layout)> {
        let (held, offset, strides) = match self.data.as_ref() {
            TensorStorage::Gpu(buf) => (Held::Own(buf), self.offset, self.strides.clone()),
            TensorStorage::Cpu(_) => {
                if !ctx.holds(self.len()) {
                    return None;
                }
                (Held::Up(GpuBuffer::from_f64(ctx, &self.numbers())), 0, Self::row_major_strides(&self.shape))
            }
        };
        if self.ndim() > shape.len() {
            return None;
        }
        let lead = shape.len() - self.ndim();
        let laid = (0..shape.len())
            .map(|d| if d < lead || (self.shape[d - lead] == 1 && shape[d] != 1) { 0 } else { strides[d - lead] })
            .collect();
        Some((held, gpu::Layout { offset, strides: laid }))
    }

    /// A tensor of `shape` made of a GPU buffer the kernels wrote in order.
    fn from_gpu(buf: GpuBuffer, shape: Vec<usize>) -> CrowTensor {
        CrowTensor { data: Arc::new(TensorStorage::Gpu(buf)), strides: Self::row_major_strides(&shape), shape, offset: 0 }
    }

    /// An element-wise operation on the GPU over an answer of `shape`, its
    /// operands tensors (where they lie, broadcast) or numbers — none
    /// where the kernels cannot take it, and the CPU computes it.
    fn on_gpu(ctx: &GpuContext, op: gpu::Op, shape: &[usize], operands: &[Side<'_>]) -> Option<CrowTensor> {
        let mut held = Vec::with_capacity(operands.len());
        for side in operands {
            held.push(match side {
                Side::Tensor(t) => Some(t.on_gpu_over(ctx, shape)?),
                Side::Number(x) => {
                    if !Self::scalar_fits(*x) {
                        return None;
                    }
                    None
                }
            });
        }
        let kernel_operands: Vec<gpu::Operand<'_>> = operands
            .iter()
            .zip(&held)
            .map(|(side, h)| match (side, h) {
                (_, Some((buf, layout))) => gpu::Operand::Numbers(buf.buffer(), layout.clone()),
                (Side::Number(x), None) => gpu::Operand::Number(*x as f32),
                (Side::Tensor(_), None) => gpu::Operand::Number(0.0),
            })
            .collect();
        let out = gpu::elementwise(ctx, op, shape, &kernel_operands)?;
        Some(Self::from_gpu(out, shape.to_vec()))
    }

    /// The tensor broadcast to `shape` (each dimension it lacks or holds
    /// once repeated): read with strides of 0 on the GPU where it lies
    /// there, zeros of the shape plus it on the CPU.
    pub fn broadcast_to(&self, shape: &[usize]) -> CrowTensor {
        if let Some((ctx, _)) = self.gpu_here()
            && let Some(t) = Self::on_gpu(ctx, gpu::Op::Copy, shape, &[Side::Tensor(self)])
        {
            return t;
        }
        CrowTensor::zeros(shape.to_vec()).add(self)
    }

    /// The tensor laid out in order on the GPU, where it lies there: itself
    /// where it already is, else its numbers copied in order on the device.
    fn gpu_in_order(&self) -> Option<CrowTensor> {
        let (ctx, buf) = self.gpu_here()?;
        if self.is_contiguous() && self.offset == 0 && buf.count() == self.len() {
            return Some(self.clone());
        }
        let layout = gpu::Layout { offset: self.offset, strides: self.strides.clone() };
        let out = gpu::elementwise(ctx, gpu::Op::Copy, &self.shape, &[gpu::Operand::Numbers(buf, layout)])?;
        Some(Self::from_gpu(out, self.shape.clone()))
    }

    /// Tensors laid into one tensor of `shape` on the GPU, each through its
    /// layout there (a join's or a stack's parts, a slice's gradient in
    /// its whole): where any part lies on the GPU, the others brought to
    /// it. None where the kernels cannot take it.
    fn gpu_laid(ctx: &GpuContext, shape: &[usize], parts: &[(&CrowTensor, gpu::Layout)]) -> Option<CrowTensor> {
        let n = Self::numel(shape);
        if !ctx.holds(n) {
            return None;
        }
        // (parts that cover the whole — a join, a stack — write every
        // number of it; a part laid into a larger whole leaves zeros)
        let covered = parts.iter().map(|(part, _)| part.len()).sum::<usize>() == n;
        let out = if covered { GpuBuffer::output(ctx, n) } else { GpuBuffer::zeros(ctx, n) };
        for (part, to) in parts {
            if part.is_empty() {
                continue;
            }
            let (held, from) = part.on_gpu_over(ctx, &part.shape)?;
            if !gpu::place(ctx, held.buffer(), &from, &out, to, &part.shape) {
                return None;
            }
        }
        Some(Self::from_gpu(out, shape.to_vec()))
    }

    /// Tensors of one shape stacked along a new `axis` into one of `shape`
    /// on the GPU, where any of them lies there.
    fn gpu_stacked(items: &[CrowTensor], axis: usize, shape: &[usize]) -> Option<CrowTensor> {
        let ctx = Self::gpu_of(&items.iter().collect::<Vec<_>>())?;
        let strides = Self::row_major_strides(shape);
        let mut inner = strides.clone();
        inner.remove(axis);
        let parts: Vec<(&CrowTensor, gpu::Layout)> = items.iter().enumerate().map(|(i, t)| (t, gpu::Layout { offset: i * strides[axis], strides: inner.clone() })).collect();
        Self::gpu_laid(ctx, shape, &parts)
    }

    /// The tensor of `shape` holding zeros but for `part`, laid at the
    /// place `at` names along each axis — where the part lies (a slice's
    /// gradient in the zeros of its whole).
    pub fn laid_into(shape: &[usize], at: &[usize], part: &CrowTensor) -> CrowTensor {
        let strides = Self::row_major_strides(shape);
        let offset: usize = at.iter().zip(&strides).map(|(a, s)| a * s).sum();
        if let Some(ctx) = Self::gpu_of(&[part])
            && part.ndim() == shape.len()
            && let Some(t) = Self::gpu_laid(ctx, shape, &[(part, gpu::Layout { offset, strides: strides.clone() })])
        {
            return t;
        }
        let mut data = vec![0.0; Self::numel(shape)];
        let numbers = part.to_vec();
        let part_strides = Self::row_major_strides(&part.shape);
        for (flat, &v) in numbers.iter().enumerate() {
            let mut remaining = flat;
            let mut place = offset;
            for d in 0..part.ndim() {
                let i = remaining / part_strides[d];
                remaining %= part_strides[d];
                place += i * strides[d];
            }
            data[place] = v;
        }
        Self::from_vec(data, shape.to_vec())
    }

    /// The matrix at a place of the leading axes: this tensor's last two
    /// axes at `lead` (an index for each axis before them, 0 along an axis
    /// of one), read where it lies — a view, nothing copied. A batched
    /// product multiplies these.
    pub(crate) fn matrix_at(&self, lead: &[usize]) -> CrowTensor {
        let n = self.ndim();
        let own = n.saturating_sub(2);
        let skip = lead.len().saturating_sub(own);
        let mut offset = self.offset;
        for d in 0..own {
            let i = if self.shape[d] == 1 { 0 } else { lead.get(skip + d).copied().unwrap_or(0) };
            offset += i * self.strides[d];
        }
        CrowTensor { data: Arc::clone(&self.data), shape: self.shape[own..].to_vec(), strides: self.strides[own..].to_vec(), offset }
    }

    /// The products of a batch on the GPU laid into one tensor of `shape`
    /// there: each a matrix `[m, n]`, in the batch's order. None where the
    /// kernels cannot take it.
    pub(crate) fn gpu_batch_of(items: &[CrowTensor], shape: &[usize]) -> Option<CrowTensor> {
        let ctx = Self::gpu_of(&items.iter().collect::<Vec<_>>())?;
        let n = shape.len();
        let each = Self::numel(&shape[n - 2..]);
        let inner = Self::row_major_strides(&shape[n - 2..]);
        let parts: Vec<(&CrowTensor, gpu::Layout)> = items.iter().enumerate().map(|(i, t)| (t, gpu::Layout { offset: i * each, strides: inner.clone() })).collect();
        Self::gpu_laid(ctx, shape, &parts)
    }

    /// The matrix product on the GPU, where either matrix lies there (the
    /// other brought to it), each read through its own offset and strides:
    /// a transposed weight is never copied. None where the kernel cannot
    /// take it, and the CPU computes it.
    pub(crate) fn gpu_matmul(&self, other: &CrowTensor) -> Option<CrowTensor> {
        let ctx = Self::gpu_of(&[self, other])?;
        if self.ndim() != 2 || other.ndim() != 2 {
            return None;
        }
        let (m, k, n) = (self.shape[0], self.shape[1], other.shape[1]);
        let (a, a_at) = self.on_gpu_over(ctx, &self.shape)?;
        let (b, b_at) = other.on_gpu_over(ctx, &other.shape)?;
        let at = gpu::Matrix { offset: a_at.offset, row: a_at.strides[0], col: a_at.strides[1] };
        let bt = gpu::Matrix { offset: b_at.offset, row: b_at.strides[0], col: b_at.strides[1] };
        let out = gpu::matmul(ctx, a.buffer(), at, b.buffer(), bt, m, k, n)?;
        Some(Self::from_gpu(out, vec![m, n]))
    }

    /// A batch of matrix products on the GPU in one run of the kernel,
    /// where either operand lies there: `lead` the batch's axes, each
    /// operand read where it lies, through its own strides (0 along an
    /// axis it is broadcast over). None where the kernel cannot take it.
    pub(crate) fn gpu_matmul_batch(&self, other: &CrowTensor, lead: &[usize]) -> Option<CrowTensor> {
        let ctx = Self::gpu_of(&[self, other])?;
        if lead.len() > gpu::BATCH_AXES || self.ndim() < 2 || other.ndim() < 2 {
            return None;
        }
        let (m, k) = (self.shape[self.ndim() - 2], self.shape[self.ndim() - 1]);
        let n = other.shape[other.ndim() - 1];
        let over = |rows: usize, cols: usize| lead.iter().copied().chain([rows, cols]).collect::<Vec<_>>();
        let (a, a_at) = self.on_gpu_over(ctx, &over(m, k))?;
        let (b, b_at) = other.on_gpu_over(ctx, &over(k, n))?;
        let axes = lead.len();
        let at = gpu::Matrix { offset: a_at.offset, row: a_at.strides[axes], col: a_at.strides[axes + 1] };
        let bt = gpu::Matrix { offset: b_at.offset, row: b_at.strides[axes], col: b_at.strides[axes + 1] };
        let batch = gpu::Batch { sizes: lead.to_vec(), a_steps: a_at.strides[..axes].to_vec(), b_steps: b_at.strides[..axes].to_vec() };
        let out = gpu::matmul_batch(ctx, a.buffer(), at, b.buffer(), bt, m, k, n, &batch)?;
        Some(Self::from_gpu(out, over(m, n)))
    }

    /// Create a CrowTensor from a GpuBuffer with a given shape.
    pub fn from_gpu_with_shape(buf: GpuBuffer, shape: Vec<usize>) -> CrowTensor {
        let strides = Self::row_major_strides(&shape);
        CrowTensor {
            data: Arc::new(TensorStorage::Gpu(buf)),
            shape,
            strides,
            offset: 0,
        }
    }

    /// Return a contiguous copy of the data in row-major order.
    /// If already contiguous, returns a cheap clone (Arc).
    pub fn to_contiguous(&self) -> CrowTensor {
        if self.is_contiguous() {
            return self.clone();
        }
        let data = self.to_vec();
        Self::from_vec(data, self.shape.clone())
    }

    /// The numbers in row-major order, read where they lie when the tensor
    /// is one contiguous run on the CPU (a compiled function's view of a
    /// vector it only reads by index), else copied out.
    pub fn numbers(&self) -> std::borrow::Cow<'_, [f64]> {
        if let TensorStorage::Cpu(d) = self.data.as_ref()
            && self.is_contiguous()
            && let Some(run) = d.get(self.offset..self.offset + self.len())
        {
            return std::borrow::Cow::Borrowed(run);
        }
        std::borrow::Cow::Owned(self.to_vec())
    }

    /// Collect all elements into a Vec<f64> in row-major order.
    /// If tensor is on GPU, downloads to CPU first.
    pub fn to_vec(&self) -> Vec<f64> {
        // Transparently handle GPU tensors
        if self.is_gpu() {
            return self.to_cpu().to_vec();
        }
        let n = self.len();
        let mut out = Vec::with_capacity(n);
        let cpu = self.cpu_data();
        if self.is_contiguous() {
            out.extend_from_slice(&cpu[self.offset..self.offset + n]);
        } else {
            // General strided iteration
            let mut indices = vec![0usize; self.ndim()];
            for _ in 0..n {
                let physical = self.offset
                    + indices
                        .iter()
                        .zip(self.strides.iter())
                        .map(|(i, s)| i * s)
                        .sum::<usize>();
                out.push(cpu[physical]);
                // Increment indices (row-major order: last dim fastest)
                for d in (0..self.ndim()).rev() {
                    indices[d] += 1;
                    if indices[d] < self.shape[d] {
                        break;
                    }
                    indices[d] = 0;
                }
            }
        }
        out
    }

    /// Get a single element by flat index (row-major order).
    pub fn get_flat(&self, flat_idx: usize) -> f64 {
        // (one number of a tensor on the GPU is read back alone: the whole
        // buffer had come back for each)
        if let Some((ctx, buf)) = self.gpu_here() {
            let place = self.offset + self.place_of(flat_idx);
            return buf.read(ctx, place, 1).first().map_or(f64::NAN, |&x| f64::from(x));
        }
        let cpu = self.cpu_data();
        if self.is_contiguous() {
            return cpu[self.offset + flat_idx];
        }
        cpu[self.offset + self.place_of(flat_idx)]
    }

    /// Where the number at a flat (row-major) index lies past the view's
    /// offset: its index along each dimension by that dimension's stride.
    fn place_of(&self, flat_idx: usize) -> usize {
        let mut remaining = flat_idx;
        let mut place = 0;
        for d in (0..self.ndim()).rev() {
            let size = self.shape[d].max(1);
            place += (remaining % size) * self.strides[d];
            remaining /= size;
        }
        place
    }

    // ── Creation ────────────────────────────────────────────────────

    /// Create a tensor from a flat Vec and shape.
    pub fn from_vec(data: Vec<f64>, shape: Vec<usize>) -> Self {
        let expected = Self::numel(&shape);
        assert_eq!(
            data.len(),
            expected,
            "data length {} does not match shape {:?} (expected {})",
            data.len(),
            shape,
            expected
        );
        let strides = Self::row_major_strides(&shape);
        CrowTensor {
            data: Arc::new(TensorStorage::Cpu(data)),
            shape,
            strides,
            offset: 0,
        }
    }

    /// Create a scalar tensor (0-dimensional).
    pub fn scalar(value: f64) -> Self {
        Self::from_vec(vec![value], vec![])
    }

    /// Create a tensor filled with zeros.
    pub fn zeros(shape: Vec<usize>) -> Self {
        let n = Self::numel(&shape);
        Self::from_vec(vec![0.0; n], shape).maybe_to_gpu()
    }

    /// Create a tensor filled with ones.
    pub fn ones(shape: Vec<usize>) -> Self {
        let n = Self::numel(&shape);
        Self::from_vec(vec![1.0; n], shape).maybe_to_gpu()
    }

    /// Create a tensor filled with a constant value.
    pub fn full(shape: Vec<usize>, value: f64) -> Self {
        let n = Self::numel(&shape);
        Self::from_vec(vec![value; n], shape).maybe_to_gpu()
    }

    /// Create a 1D tensor with values from start (inclusive) to end (exclusive), stepping by step.
    /// (Each is the start and its steps, their count worked out first: a step
    /// added to the number before drifted, and one too small to move it,
    /// 1.0 at 10^16, was added for ever.)
    pub fn arange(start: f64, end: f64, step: f64) -> Self {
        assert!(step != 0.0, "arange: step cannot be zero");
        let before = |v: f64| if step > 0.0 { v < end } else { step < 0.0 && v > end };
        let count = if before(start) { ((end - start) / step).ceil().max(1.0) as usize } else { 0 };
        let data: Vec<f64> = (0..count).map(|i| if i == 0 { start } else { start + i as f64 * step }).take_while(|&v| before(v)).collect();
        let n = data.len();
        Self::from_vec(data, vec![n]).maybe_to_gpu()
    }

    /// Create a 1D tensor with `n` evenly spaced values from start to end (inclusive).
    pub fn linspace(start: f64, end: f64, n: usize) -> Self {
        if n == 0 {
            return Self::from_vec(vec![], vec![0]);
        }
        if n == 1 {
            return Self::from_vec(vec![start], vec![1]);
        }
        let step = (end - start) / (n - 1) as f64;
        // (the last is `end` itself, as numpy's is: `start + step * (n - 1)`
        // can lose it — linspace[2.0 ^ 63, 2.5, 3] had ended at 0)
        let data: Vec<f64> = (0..n).map(|i| if i == n - 1 { end } else { start + step * i as f64 }).collect();
        Self::from_vec(data, vec![n]).maybe_to_gpu()
    }

    /// Create an identity matrix of size n×n.
    pub fn eye(n: usize) -> Self {
        let mut data = vec![0.0; n * n];
        for i in 0..n {
            data[i * n + i] = 1.0;
        }
        Self::from_vec(data, vec![n, n]).maybe_to_gpu()
    }

    /// Create a diagonal matrix from a 1D tensor, or extract the diagonal of
    /// a 2D tensor; any other rank is the reason.
    pub fn diag(tensor: &CrowTensor) -> Result<Self, String> {
        if tensor.ndim() == 1 {
            // 1D → diagonal matrix
            let n = tensor.len();
            let mut data = vec![0.0; n * n];
            for i in 0..n {
                data[i * n + i] = tensor.get_flat(i);
            }
            Ok(Self::from_vec(data, vec![n, n]))
        } else if tensor.ndim() == 2 {
            // 2D → extract diagonal
            let n = tensor.shape[0].min(tensor.shape[1]);
            let cpu = tensor.cpu_data();
            let data: Vec<f64> = (0..n)
                .map(|i| {
                    let physical = tensor.offset + i * tensor.strides[0] + i * tensor.strides[1];
                    cpu[physical]
                })
                .collect();
            Ok(Self::from_vec(data, vec![n]))
        } else {
            Err(format!("diag: expected a 1D or 2D tensor, got {}D", tensor.ndim()))
        }
    }

    /// Create a tensor with uniform random values in [0, 1).
    pub fn rand(shape: Vec<usize>) -> Self {
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| r.random::<f64>());
        Self::from_vec(data, shape).maybe_to_gpu()
    }

    /// Create a tensor with uniform random values in [low, high).
    pub fn rand_range(shape: Vec<usize>, low: f64, high: f64) -> Self {
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| r.random::<f64>() * (high - low) + low);
        Self::from_vec(data, shape).maybe_to_gpu()
    }

    /// Create a tensor with Poisson-distributed random values.
    /// (its parameters checked: the reason, never a panic)
    pub fn poisson(shape: Vec<usize>, lambda: f64) -> Result<Self, String> {
        use rand_distr::Poisson;
        let dist: Poisson<f64> = Poisson::new(lambda).map_err(|_| {
            if lambda > 0.0 { format!("poisson: lambda must be at most {}", Poisson::<f64>::MAX_LAMBDA) } else { "poisson: lambda must be > 0".to_string() }
        })?;
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| {
            let v: f64 = dist.sample(r);
            v
        });
        Ok(Self::from_vec(data, shape).maybe_to_gpu())
    }

    /// Create a tensor with Bernoulli-distributed random values (0.0 or 1.0).
    /// (its parameters checked: the reason, never a panic)
    pub fn bernoulli(shape: Vec<usize>, p: f64) -> Result<Self, String> {
        use rand_distr::Bernoulli;
        let dist = Bernoulli::new(p).map_err(|_| "bernoulli: p must be in [0, 1]".to_string())?;
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| if dist.sample(r) { 1.0 } else { 0.0 });
        Ok(Self::from_vec(data, shape).maybe_to_gpu())
    }

    /// Create a tensor with Gamma-distributed random values.
    /// (its parameters checked: the reason, never a panic)
    /// Gamma-distributed values of shape α and RATE β (the mean α/β), as
    /// the (α, β) of the textbooks, Stan, R and PyTorch: `gamma_dist[1, λ]`
    /// is `exponential[λ]`, which takes a rate. (rand_distr's Gamma takes a
    /// scale, and β had been handed to it as one: the mean had been α·β.)
    pub fn gamma_dist(shape: Vec<usize>, alpha: f64, beta: f64) -> Result<Self, String> {
        use rand_distr::Gamma;
        let refused = || "gamma_dist: alpha and beta must be > 0".to_string();
        if !(beta > 0.0 && beta.is_finite()) {
            return Err(refused());
        }
        let dist: Gamma<f64> = Gamma::new(alpha, 1.0 / beta).map_err(|_| refused())?;
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| dist.sample(r));
        Ok(Self::from_vec(data, shape).maybe_to_gpu())
    }

    /// Create a tensor with Beta-distributed random values.
    /// (its parameters checked: the reason, never a panic)
    pub fn beta_dist(shape: Vec<usize>, alpha: f64, beta: f64) -> Result<Self, String> {
        use rand_distr::Beta;
        let dist: Beta<f64> = Beta::new(alpha, beta).map_err(|_| "beta_dist: alpha and beta must be > 0".to_string())?;
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| dist.sample(r));
        Ok(Self::from_vec(data, shape).maybe_to_gpu())
    }

    /// Create a tensor with Exponential-distributed random values.
    /// (its parameters checked: the reason, never a panic)
    pub fn exponential(shape: Vec<usize>, lambda: f64) -> Result<Self, String> {
        use rand_distr::Exp;
        let dist: Exp<f64> = Exp::new(lambda).map_err(|_| "exponential: lambda must be 0 or more".to_string())?;
        let n = Self::numel(&shape);
        let data = rng::gen_random_vec(n, |r| dist.sample(r));
        Ok(Self::from_vec(data, shape).maybe_to_gpu())
    }

    /// Shuffle tensor elements randomly (returns new tensor).
    pub fn shuffle(&self) -> Self {
        use rand::seq::SliceRandom;
        let mut data = self.to_vec();
        rng::with_rng(|r| data.shuffle(r));
        Self::from_vec(data, self.shape.clone())
    }

    /// Randomly sample n elements from the tensor (without replacement).
    pub fn choice(&self, n: usize) -> Self {
        use rand::seq::index::sample;
        let len = self.len();
        assert!(n <= len, "choice: n ({}) must be <= tensor length ({})", n, len);
        let flat = self.to_vec();
        let mut result = Vec::with_capacity(n);
        rng::with_rng(|r| {
            let indices = sample(r, len, n);
            for i in indices {
                result.push(flat[i]);
            }
        });
        Self::from_vec(result, vec![n])
    }

    /// Random permutation of 0..n as a tensor.
    pub fn permutation(n: usize) -> Self {
        use rand::seq::SliceRandom;
        let mut data: Vec<f64> = (0..n).map(|i| i as f64).collect();
        rng::with_rng(|r| data.shuffle(r));
        Self::from_vec(data, vec![n])
    }

    // ── Reshaping & Views ───────────────────────────────────────────

    /// Transpose: swap the last two dimensions. Zero-copy (shared Arc).
    pub fn transpose(&self) -> CrowTensor {
        assert!(
            self.ndim() >= 2,
            "transpose: need at least 2 dimensions, got {}",
            self.ndim()
        );
        let n = self.ndim();
        let mut new_shape = self.shape.clone();
        let mut new_strides = self.strides.clone();
        new_shape.swap(n - 2, n - 1);
        new_strides.swap(n - 2, n - 1);
        CrowTensor {
            data: Arc::clone(&self.data),
            shape: new_shape,
            strides: new_strides,
            offset: self.offset,
        }
    }

    /// Reshape to a new shape. Zero-copy if contiguous, copies otherwise.
    pub fn reshape(&self, new_shape: Vec<usize>) -> CrowTensor {
        let new_numel = Self::numel(&new_shape);
        assert_eq!(
            self.len(),
            new_numel,
            "reshape: cannot reshape {} elements into shape {:?} ({} elements)",
            self.len(),
            new_shape,
            new_numel
        );
        if self.is_contiguous() {
            // Zero-copy: same data, new shape
            CrowTensor {
                data: Arc::clone(&self.data),
                shape: new_shape.clone(),
                strides: Self::row_major_strides(&new_shape),
                offset: self.offset,
            }
        } else if let Some(laid) = self.gpu_in_order() {
            // a view of a tensor on the GPU laid out in order there
            laid.reshape(new_shape)
        } else {
            // Must copy to make contiguous first
            let data = self.to_vec();
            Self::from_vec(data, new_shape)
        }
    }

    /// Flatten to 1D.
    pub fn flatten(&self) -> CrowTensor {
        self.reshape(vec![self.len()])
    }

    /// Slice along a given axis. Zero-copy.
    pub fn slice(&self, axis: usize, start: usize, end: usize) -> CrowTensor {
        assert!(axis < self.ndim(), "slice: axis {} out of range", axis);
        assert!(
            end <= self.shape[axis],
            "slice: end {} exceeds axis size {}",
            end,
            self.shape[axis]
        );
        assert!(start <= end, "slice: start {} > end {}", start, end);
        let mut new_shape = self.shape.clone();
        new_shape[axis] = end - start;
        let new_offset = self.offset + start * self.strides[axis];
        CrowTensor {
            data: Arc::clone(&self.data),
            shape: new_shape,
            strides: self.strides.clone(),
            offset: new_offset,
        }
    }
}

// ── Element-wise operations ─────────────────────────────────────────────

impl CrowTensor {
    /// Apply a unary function element-wise, producing a new tensor.
    pub fn map(&self, f: impl Fn(f64) -> f64) -> CrowTensor {
        let data: Vec<f64> = self.to_vec().into_iter().map(f).collect();
        Self::from_vec(data, self.shape.clone())
    }

    /// Apply a binary function element-wise with broadcasting.
    pub fn zip_with(&self, other: &CrowTensor, f: impl Fn(f64, f64) -> f64) -> CrowTensor {
        // Same shape — fast path
        if self.shape == other.shape {
            let a = self.to_vec();
            let b = other.to_vec();
            let data: Vec<f64> = a.iter().zip(b.iter()).map(|(&x, &y)| f(x, y)).collect();
            return Self::from_vec(data, self.shape.clone());
        }
        // Broadcasting
        let out_shape = Self::broadcast_shape(&self.shape, &other.shape);
        let n = Self::numel(&out_shape);
        let mut data = Vec::with_capacity(n);
        let out_strides = Self::row_major_strides(&out_shape);
        let (a_data, b_data) = (self.cpu_data(), other.cpu_data());
        for flat in 0..n {
            let mut remaining = flat;
            let mut a_idx = 0usize;
            let mut b_idx = 0usize;
            let a_ndim = self.ndim();
            let b_ndim = other.ndim();
            let out_ndim = out_shape.len();
            for d in 0..out_ndim {
                let idx = remaining / out_strides[d];
                remaining %= out_strides[d];
                // Map to source dimensions (right-aligned)
                let a_d = (d + a_ndim).wrapping_sub(out_ndim);
                let b_d = (d + b_ndim).wrapping_sub(out_ndim);
                if a_d < a_ndim {
                    let a_dim_idx = if self.shape[a_d] == 1 { 0 } else { idx };
                    a_idx += a_dim_idx * self.strides[a_d];
                }
                if b_d < b_ndim {
                    let b_dim_idx = if other.shape[b_d] == 1 { 0 } else { idx };
                    b_idx += b_dim_idx * other.strides[b_d];
                }
            }
            let a_val = a_data[self.offset + a_idx];
            let b_val = b_data[other.offset + b_idx];
            data.push(f(a_val, b_val));
        }
        Self::from_vec(data, out_shape)
    }

    /// Compute broadcast-compatible output shape.
    #[expect(clippy::panic, reason = "an invariant, never a user's argument: every caller checks `meets` first — try_elementwise for the operators, the math, nn and special entry points for the builtins (docs/bug-classes.md §3)")]
    pub(crate) fn broadcast_shape(a: &[usize], b: &[usize]) -> Vec<usize> {
        let max_ndim = a.len().max(b.len());
        let mut out = Vec::with_capacity(max_ndim);
        for i in 0..max_ndim {
            let da = if i < max_ndim - a.len() {
                1
            } else {
                a[i - (max_ndim - a.len())]
            };
            let db = if i < max_ndim - b.len() {
                1
            } else {
                b[i - (max_ndim - b.len())]
            };
            if da == db {
                out.push(da);
            } else if da == 1 {
                out.push(db);
            } else if db == 1 {
                out.push(da);
            } else {
                panic!(
                    "broadcast: incompatible shapes {:?} and {:?} at dimension {}",
                    a, b, i
                );
            }
        }
        out
    }

    // Convenience element-wise ops

    /// An operation of two tensors, broadcast: on the GPU where either lies
    /// there (the other brought to it), else each pair of numbers by
    /// `cpu_fn`. The kernel had taken two whole buffers of one shape, and a
    /// bias added to a batch's rows, a view of a parameter vector, had run
    /// on the CPU.
    fn gpu_binary_or_cpu(&self, other: &CrowTensor, op: gpu::Op, cpu_fn: impl Fn(f64, f64) -> f64) -> CrowTensor {
        if let Some(ctx) = Self::gpu_of(&[self, other]) {
            let shape = if self.shape == other.shape { self.shape.clone() } else { Self::broadcast_shape(&self.shape, &other.shape) };
            if let Some(t) = Self::on_gpu(ctx, op, &shape, &[Side::Tensor(self), Side::Tensor(other)]) {
                return t;
            }
        }
        self.zip_with(other, cpu_fn)
    }

    /// An operation of each number of the tensor: on the GPU where it lies
    /// there, read through its own offset and strides, else by `cpu_fn`.
    pub(crate) fn gpu_unary_or_cpu(&self, op: gpu::Op, cpu_fn: impl Fn(f64) -> f64) -> CrowTensor {
        if let Some((ctx, _)) = self.gpu_here()
            && let Some(t) = Self::on_gpu(ctx, op, &self.shape, &[Side::Tensor(self)])
        {
            return t;
        }
        self.map(cpu_fn)
    }

    /// An operation of each number of the tensor and a number: on the GPU
    /// where the tensor lies there and an f32 holds the number, else by
    /// `cpu_fn`. `number_first` puts the number on the left (`s / x`).
    fn gpu_scalar_or_cpu(&self, op: gpu::Op, s: f64, number_first: bool, cpu_fn: impl Fn(f64) -> f64) -> CrowTensor {
        if let Some((ctx, _)) = self.gpu_here() {
            let sides = if number_first { [Side::Number(s), Side::Tensor(self)] } else { [Side::Tensor(self), Side::Number(s)] };
            if let Some(t) = Self::on_gpu(ctx, op, &self.shape, &sides) {
                return t;
            }
        }
        self.map(cpu_fn)
    }

    /// An element-wise operation between tensors (`+`, `-`, `.*`, `./`,
    /// `.^`, named by its sign), or the reason their shapes do not meet as
    /// a value the caller reports: never a panic. The words are the ones
    /// the lowering refuses a program with when it knows both shapes.
    pub fn try_elementwise(&self, other: &CrowTensor, sign: &str) -> Result<CrowTensor, String> {
        self.meets(other, sign)?;
        Ok(match sign {
            "+" => self.add(other),
            "-" => self.sub(other),
            ".*" => self.mul(other),
            "./" => self.div(other),
            _ => self.pow(other),
        })
    }

    /// Whether two tensors' shapes broadcast for an element-wise operation
    /// named by `sign`: each pair of dimensions equal, or one of them 1.
    pub fn meets(&self, other: &CrowTensor, sign: &str) -> Result<(), String> {
        Self::meets_shapes(self.shape(), other.shape(), sign)
    }

    /// Whether two shapes broadcast for an element-wise operation named by
    /// `sign` (`meets`, by the shapes alone: a fused chain checks each
    /// operator's operands before it computes any).
    pub fn meets_shapes(a: &[usize], b: &[usize], sign: &str) -> Result<(), String> {
        let n = a.len().max(b.len());
        for i in 0..n {
            let da = if i < n - a.len() { 1 } else { a[i - (n - a.len())] };
            let db = if i < n - b.len() { 1 } else { b[i - (n - b.len())] };
            if da != db && da != 1 && db != 1 {
                return Err(format!(
                    "`{}` of tensors of shapes {:?} and {:?}: dimension {} is {} in one and {} in the other — an element-wise operation needs each pair equal, or one of them 1",
                    sign, a, b, i + 1, da, db
                ));
            }
        }
        Ok(())
    }

    pub fn add(&self, other: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(other, gpu::Op::Add, |a, b| a + b)
    }

    pub fn sub(&self, other: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(other, gpu::Op::Sub, |a, b| a - b)
    }

    pub fn mul(&self, other: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(other, gpu::Op::Mul, |a, b| a * b)
    }

    pub fn div(&self, other: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(other, gpu::Op::Div, |a, b| a / b)
    }

    pub fn neg(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Neg, |x| -x)
    }

    pub fn abs(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Abs, |x| x.abs())
    }

    pub fn exp(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Exp, |x| x.exp())
    }

    pub fn log(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Log, |x| x.ln())
    }

    pub fn log2(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Log2, |x| x.log2())
    }

    pub fn log10(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Log10, |x| x.log10())
    }

    /// ln(1 + x), exact where x is near 0 (where `ln[1 + x]` loses x).
    pub fn log1p(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Log1p, |x| x.ln_1p())
    }

    /// exp(x) − 1, exact where x is near 0.
    pub fn expm1(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Expm1, |x| x.exp_m1())
    }

    pub fn sqrt(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Sqrt, |x| x.sqrt())
    }

    pub fn sin(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Sin, crate::math::sine)
    }

    pub fn cos(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Cos, crate::math::cosine)
    }

    pub fn pow(&self, exponent: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(exponent, gpu::Op::Pow, |a, b| a.powf(b))
    }

    /// Every element to a power: `t ^ s` and `t .^ s`, as `pow` of the
    /// number's tensor answers.
    pub fn pow_scalar(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Pow, s, false, |x| x.powf(s))
    }

    /// Add a scalar to every element.
    pub fn add_scalar(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Add, s, false, |x| x + s)
    }

    /// Multiply every element by a scalar.
    pub fn mul_scalar(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Mul, s, false, |x| x * s)
    }

    /// Subtract a scalar from every element: on the GPU as on the CPU, one
    /// function both modes call — the interpreter had added the negative
    /// there and the compiled program subtracted on the CPU, and a tensor
    /// on the GPU answered two ways.
    pub fn sub_scalar(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Sub, s, false, |x| x - s)
    }

    /// A scalar divided by every element, `s / x`, where the tensor lies
    /// (both modes call this: the compiled program had divided on the CPU
    /// where the interpreter divided on the GPU).
    pub fn scalar_div(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Div, s, true, |x| s / x)
    }

    /// Divide every element by a scalar: each number divided, as `x / s`
    /// divides one. (A multiply by `1 / s` rounds twice — `[3.0] / 2.5` had
    /// been `1.2000000000000002`, where numpy and the scalar are `1.2`.)
    pub fn div_scalar(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Div, s, false, |x| x / s)
    }

    /// Each number compared with `s`: 1 where the comparison holds, 0
    /// where it does not — the mask a gradient multiplies by (a clip's
    /// inside), where the tensor lies.
    pub fn compared(&self, cmp: Compare, s: f64) -> CrowTensor {
        let (op, f): (gpu::Op, fn(f64, f64) -> bool) = match cmp {
            Compare::Gt => (gpu::Op::Gt, |x, s| x > s),
            Compare::Lt => (gpu::Op::Lt, |x, s| x < s),
            Compare::Ge => (gpu::Op::Ge, |x, s| x >= s),
            Compare::Le => (gpu::Op::Le, |x, s| x <= s),
        };
        self.gpu_scalar_or_cpu(op, s, false, |x| if f(x, s) { 1.0 } else { 0.0 })
    }

    // ── Additional element-wise math ────────────────────────────────────

    pub fn sign(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Sign, |x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 })
    }

    pub fn floor(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Floor, |x| x.floor())
    }

    pub fn ceil(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Ceil, |x| x.ceil())
    }

    pub fn round(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Round, |x| x.round())
    }

    pub fn clip(&self, lo: f64, hi: f64) -> CrowTensor {
        if let Some((ctx, _)) = self.gpu_here() {
            // (a bound past f32's range, an infinity, is held as f32's
            // largest number, which every finite number there passes:
            // relu is `clip[x, 0.0, inf]`, and the infinity had kept every
            // relu of a network on the GPU off it, its numbers read back
            // and sent again at each)
            let edge = f64::from(f32::MAX);
            let sides = [Side::Tensor(self), Side::Number(lo.max(-edge)), Side::Number(hi.min(edge))];
            if let Some(t) = Self::on_gpu(ctx, gpu::Op::Clip, &self.shape, &sides) {
                return t;
            }
        }
        // (a NaN stays one: f64's own max and min answer the bound)
        self.map(|x| if x.is_nan() { x } else { x.max(lo).min(hi) })
    }

    pub fn modulo(&self, other: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(other, gpu::Op::Mod, |a, b| a % b)
    }

    pub fn modulo_scalar(&self, s: f64) -> CrowTensor {
        self.gpu_scalar_or_cpu(gpu::Op::Mod, s, false, |x| x % s)
    }

    // ── Trigonometry ────────────────────────────────────────────────────

    pub fn tan(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Tan, |x| x.tan())
    }

    pub fn asin(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Asin, |x| x.asin())
    }

    pub fn acos(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Acos, |x| x.acos())
    }

    pub fn atan(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Atan, |x| x.atan())
    }

    pub fn atan2(&self, other: &CrowTensor) -> CrowTensor {
        self.gpu_binary_or_cpu(other, gpu::Op::Atan2, |a, b| a.atan2(b))
    }

    pub fn sinh(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Sinh, |x| x.sinh())
    }

    pub fn cosh(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Cosh, |x| x.cosh())
    }

    pub fn tanh(&self) -> CrowTensor {
        self.gpu_unary_or_cpu(gpu::Op::Tanh, |x| x.tanh())
    }
}

/// A comparison of each number with one (`CrowTensor::compared`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Gt,
    Lt,
    Ge,
    Le,
}

/// A tensor's numbers on the GPU for one kernel: its own buffer, or one its
/// numbers were uploaded into for the kernel.
enum Held<'a> {
    Own(&'a GpuBuffer),
    Up(GpuBuffer),
}

impl Held<'_> {
    fn buffer(&self) -> &GpuBuffer {
        match self {
            Held::Own(b) => b,
            Held::Up(b) => b,
        }
    }
}

/// An operand of an element-wise operation: a tensor, or a number beside
/// one.
enum Side<'a> {
    Tensor(&'a CrowTensor),
    Number(f64),
}

// ── Reductions ──────────────────────────────────────────────────────────

impl CrowTensor {
    /// Iterate over all elements without allocating.
    /// For contiguous tensors, iterates directly over the data slice.
    /// For non-contiguous or GPU tensors, falls back to `to_vec()`.
    #[inline]
    fn reduce<F>(&self, init: f64, f: F) -> f64
    where F: Fn(f64, f64) -> f64 {
        if self.is_gpu() {
            let v = self.to_cpu().to_vec();
            return v.iter().copied().fold(init, &f);
        }
        let cpu = self.cpu_data();
        if self.is_contiguous() {
            let slice = &cpu[self.offset..self.offset + self.len()];
            slice.iter().copied().fold(init, f)
        } else {
            // Non-contiguous: iterate via index calculation (no alloc)
            let n = self.len();
            let ndim = self.shape.len();
            let mut acc = init;
            let mut idx = vec![0usize; ndim];
            for _ in 0..n {
                let offset: usize = idx.iter().zip(self.strides.iter()).map(|(i, s)| i * s).sum::<usize>() + self.offset;
                acc = f(acc, cpu[offset]);
                // Increment index (row-major order)
                for d in (0..ndim).rev() {
                    idx[d] += 1;
                    if idx[d] < self.shape[d] {
                        break;
                    }
                    idx[d] = 0;
                }
            }
            acc
        }
    }

    /// Sum all elements.
    pub fn sum(&self) -> f64 {
        if let Some((ctx, _)) = self.gpu_here() {
            // (summed on the device, the view's own numbers laid in order
            // there first: the buffer a view shares holds others)
            if let Some(laid) = self.gpu_in_order()
                && let Some((_, buf)) = laid.gpu_here()
            {
                return gpu::sum(ctx, buf, laid.len());
            }
            return self.to_cpu().sum();
        }
        let cpu = self.cpu_data();
        if self.is_contiguous() {
            // Use chunked summation for better auto-vectorization
            let slice = &cpu[self.offset..self.offset + self.len()];
            chunked_sum(slice)
        } else {
            self.reduce(0.0, |a, b| a + b)
        }
    }

    /// The sum of all elements as a tensor of no dimensions, left on the
    /// GPU where the tensor lies there (a loss a gradient is taken of,
    /// which nothing reads as a number), else `sum`'s number.
    pub fn sum_tensor(&self) -> CrowTensor {
        if let Some((ctx, _)) = self.gpu_here()
            && let Some(laid) = self.gpu_in_order()
            && let Some((_, buf)) = laid.gpu_here()
            && let Some(one) = gpu::total(ctx, buf, laid.len())
        {
            return Self::from_gpu(one, vec![]);
        }
        CrowTensor::scalar(self.sum())
    }

    /// The mean of all elements as a tensor of no dimensions, on the GPU
    /// where the tensor lies there, else `mean`'s number.
    pub fn mean_tensor(&self) -> CrowTensor {
        let n = self.len();
        if n > 0 && self.is_gpu() {
            let total = self.sum_tensor();
            if total.is_gpu() {
                return total.div_scalar(n as f64);
            }
        }
        CrowTensor::scalar(self.mean())
    }

    /// Mean of all elements.
    pub fn mean(&self) -> f64 {
        let n = self.len();
        if n == 0 {
            return f64::NAN;
        }
        self.sum() / n as f64
    }

    /// Maximum element: NaN where the tensor holds one (as numpy's and IEEE
    /// 754's `maximum` answer, and as `sum` carries one), -inf of none —
    /// `math::max` stops there, and what reads a tensor it made holds one.
    pub fn max(&self) -> f64 {
        if self.is_gpu() {
            return self.to_cpu().max();
        }
        let cpu = self.cpu_data();
        if self.is_contiguous() {
            let slice = &cpu[self.offset..self.offset + self.len()];
            // (the fold skips a NaN, as f64's max does, and runs a vector's
            // width at a time; a second pass says whether there was one)
            let m = chunked_reduce(slice, f64::NEG_INFINITY, |a, b| a.max(b));
            if slice.iter().any(|v| v.is_nan()) { f64::NAN } else { m }
        } else {
            self.reduce(f64::NEG_INFINITY, nan_max)
        }
    }

    /// Minimum element: NaN where the tensor holds one, +inf of none.
    pub fn min(&self) -> f64 {
        if self.is_gpu() {
            return self.to_cpu().min();
        }
        let cpu = self.cpu_data();
        if self.is_contiguous() {
            let slice = &cpu[self.offset..self.offset + self.len()];
            let m = chunked_reduce(slice, f64::INFINITY, |a, b| a.min(b));
            if slice.iter().any(|v| v.is_nan()) { f64::NAN } else { m }
        } else {
            self.reduce(f64::INFINITY, nan_min)
        }
    }

    /// Product of all elements.
    pub fn prod(&self) -> f64 {
        self.reduce(1.0, |a, b| a * b)
    }

    /// Index of maximum element (flat index).
    pub fn argmax(&self) -> usize {
        self.place(larger)
    }

    /// Index of minimum element (flat index).
    pub fn argmin(&self) -> usize {
        self.place(smaller)
    }

    /// The flat index of the first of the numbers nothing after it betters.
    fn place(&self, better: impl Fn(f64, f64) -> bool) -> usize {
        let data = self.to_vec();
        let mut at = 0;
        for (i, &v) in data.iter().enumerate().skip(1) {
            if better(v, data[at]) {
                at = i;
            }
        }
        at
    }

    /// Sum along a given axis, reducing that dimension.
    pub fn sum_axis(&self, axis: usize) -> CrowTensor {
        assert!(axis < self.ndim(), "sum_axis: axis {} out of range", axis);
        let mut new_shape: Vec<usize> = self.shape.clone();
        let _axis_size = new_shape.remove(axis);
        if new_shape.is_empty() {
            // a vector summed to a number (left on the GPU where it lies)
            return self.sum_tensor();
        }
        if let Some(t) = self.gpu_reduced(gpu::Reduce::Sum, axis, &new_shape) {
            return t;
        }
        let out_n = Self::numel(&new_shape);
        let mut data = vec![0.0; out_n];
        let out_strides = Self::row_major_strides(&new_shape);
        let src = self.to_vec();
        let src_strides = Self::row_major_strides(&self.shape);
        for flat in 0..self.len() {
            // Compute multi-dim index in source
            let mut remaining = flat;
            let mut out_flat = 0usize;
            let mut out_dim = 0;
            for d in 0..self.ndim() {
                let idx = remaining / src_strides[d];
                remaining %= src_strides[d];
                if d != axis {
                    out_flat += idx * out_strides[out_dim];
                    out_dim += 1;
                }
            }
            data[out_flat] += src[flat];
        }
        Self::from_vec(data, new_shape)
    }

    /// Mean along a given axis.
    pub fn mean_axis(&self, axis: usize) -> CrowTensor {
        let axis_size = self.shape[axis] as f64;
        self.sum_axis(axis).div_scalar(axis_size)
    }

    /// A reduction along an axis on the GPU, where the tensor lies there:
    /// read through its own offset and strides, the answer of the shape
    /// `kept` left on the device. None where the kernel cannot take it.
    fn gpu_reduced(&self, op: gpu::Reduce, axis: usize, kept: &[usize]) -> Option<CrowTensor> {
        let (ctx, buf) = self.gpu_here()?;
        let out = gpu::reduce_axis(ctx, op, buf, self.offset, &self.shape, &self.strides, axis)?;
        Some(Self::from_gpu(out, kept.to_vec()))
    }

    /// Generic reduction along an axis with an initial value and combining
    /// function (`op` on the GPU, where the tensor lies there).
    fn reduce_axis(&self, axis: usize, op: gpu::Reduce, init: f64, f: impl Fn(f64, f64) -> f64) -> CrowTensor {
        assert!(axis < self.ndim(), "reduce_axis: axis {} out of range", axis);
        let mut new_shape: Vec<usize> = self.shape.clone();
        let _axis_size = new_shape.remove(axis);
        if new_shape.is_empty() {
            let data = self.to_vec();
            let result = data.iter().copied().fold(init, &f);
            return CrowTensor::scalar(result);
        }
        if let Some(t) = self.gpu_reduced(op, axis, &new_shape) {
            return t;
        }
        let out_n = Self::numel(&new_shape);
        let mut data = vec![init; out_n];
        let out_strides = Self::row_major_strides(&new_shape);
        let src = self.to_vec();
        let src_strides = Self::row_major_strides(&self.shape);
        for flat in 0..self.len() {
            let mut remaining = flat;
            let mut out_flat = 0usize;
            let mut out_dim = 0;
            for d in 0..self.ndim() {
                let idx = remaining / src_strides[d];
                remaining %= src_strides[d];
                if d != axis {
                    out_flat += idx * out_strides[out_dim];
                    out_dim += 1;
                }
            }
            data[out_flat] = f(data[out_flat], src[flat]);
        }
        Self::from_vec(data, new_shape)
    }

    /// Max along a given axis (NaN where the numbers reduced hold one).
    pub fn max_axis(&self, axis: usize) -> CrowTensor {
        self.reduce_axis(axis, gpu::Reduce::Max, f64::NEG_INFINITY, nan_max)
    }

    /// Min along a given axis (NaN where the numbers reduced hold one).
    pub fn min_axis(&self, axis: usize) -> CrowTensor {
        self.reduce_axis(axis, gpu::Reduce::Min, f64::INFINITY, nan_min)
    }

    /// Product along a given axis.
    pub fn prod_axis(&self, axis: usize) -> CrowTensor {
        self.reduce_axis(axis, gpu::Reduce::Prod, 1.0, |a, b| a * b)
    }

    // ── Sorting & Selection ────────────────────────────────────────────

    /// Sort elements in ascending order (flattened).
    pub fn sort(&self) -> CrowTensor {
        let data = crate::core::sort_floats(self.to_vec());
        let len = data.len();
        Self::from_vec(data, vec![len])
    }

    /// Return indices that would sort the tensor (flattened).
    pub fn argsort(&self) -> CrowTensor {
        let data = self.to_vec();
        let mut indices: Vec<usize> = (0..data.len()).collect();
        indices.sort_by(|&a, &b| crate::core::order_floats(&data[a], &data[b]));
        let len = indices.len();
        Self::from_vec(indices.into_iter().map(|i| i as f64).collect(), vec![len])
    }

    /// Return the top-k largest values (sorted descending; a NaN is the
    /// largest, as `max` answers it).
    pub fn topk(&self, k: usize) -> CrowTensor {
        let mut data = self.to_vec();
        data.sort_by(|a, b| crate::core::order_floats(b, a));
        let k = k.min(data.len());
        Self::from_vec(data[..k].to_vec(), vec![k])
    }

    /// Return unique values (sorted, one NaN last where any is held).
    pub fn unique(&self) -> CrowTensor {
        let mut data = crate::core::sort_floats(self.to_vec());
        data.dedup_by(|a, b| a == b || (a.is_nan() && b.is_nan()));
        let len = data.len();
        Self::from_vec(data, vec![len])
    }

    // ── Cumulative Ops ──────────────────────────────────────────────

    /// Cumulative sum (flattened).
    pub fn cumsum(&self) -> CrowTensor {
        let data = self.to_vec();
        let mut result = Vec::with_capacity(data.len());
        let mut acc = 0.0;
        for &v in &data {
            acc += v;
            result.push(acc);
        }
        Self::from_vec(result, self.shape.clone())
    }

    /// Cumulative product (flattened).
    pub fn cumprod(&self) -> CrowTensor {
        let data = self.to_vec();
        let mut result = Vec::with_capacity(data.len());
        let mut acc = 1.0;
        for &v in &data {
            acc *= v;
            result.push(acc);
        }
        Self::from_vec(result, self.shape.clone())
    }

    /// Conditional selection: where cond is nonzero, take from self, else from other.
    pub fn where_cond(&self, on_true: &CrowTensor, on_false: &CrowTensor) -> CrowTensor {
        if self.shape == on_true.shape
            && self.shape == on_false.shape
            && let Some(ctx) = Self::gpu_of(&[self, on_true, on_false])
            && let Some(t) = Self::on_gpu(ctx, gpu::Op::Where, &self.shape, &[Side::Tensor(self), Side::Tensor(on_true), Side::Tensor(on_false)])
        {
            return t;
        }
        let cond = self.to_vec();
        let a = on_true.to_vec();
        let b = on_false.to_vec();
        assert_eq!(cond.len(), a.len(), "where: cond and a must have same length");
        assert_eq!(cond.len(), b.len(), "where: cond and b must have same length");
        let data: Vec<f64> = cond.iter().zip(a.iter().zip(b.iter()))
            .map(|(&c, (&av, &bv))| if c != 0.0 { av } else { bv })
            .collect();
        Self::from_vec(data, self.shape.clone())
    }

    // ── Advanced Indexing ─────────────────────────────────────────────

    /// Gather elements by index array. For a 1D tensor, returns elements at the given indices.
    /// The indices tensor contains integer indices (as f64).
    /// `t[indices]`: the elements at the indices (a negative one counts
    /// from the end), or the reason one is outside — the same words as
    /// `xs[i]`, in both modes (the kernel asserted it: a panic).
    pub fn try_gather(&self, indices: &CrowTensor) -> Result<CrowTensor, String> {
        let at = self.positions_read(indices)?;
        Ok(self.gathered_at(indices, &at))
    }

    /// Where each of the positions reads this tensor's numbers, checked:
    /// a whole number, a negative one counted from the end, inside the
    /// tensor — checked here, where they are read, on the GPU too, so a
    /// position past the end stops the program at its line in the same
    /// words wherever the numbers lie.
    pub fn positions_read(&self, indices: &CrowTensor) -> Result<Vec<usize>, String> {
        let n = self.len();
        // (a tensor on the GPU holds 32-bit floats, which count exactly to
        // 16,777,216 only: positions computed there into a larger tensor
        // had read the numbers beside the ones asked for, silently — a
        // table of 49 million numbers gathered a batch of other rows)
        if indices.is_gpu() && n > Self::GPU_EXACT {
            return Err(format!(
                "positions held on the GPU are exact only up to {}, and they read a tensor of {} numbers — take the part wanted with slice first, or compute the positions before gpu[]",
                Self::GPU_EXACT, n
            ));
        }
        indices.numbers().iter().map(|&i| crate::stops::item(Self::position(i)?, n)).collect()
    }

    /// The largest whole number below which every whole number is a
    /// 32-bit float, as a tensor on the GPU holds its numbers.
    pub const GPU_EXACT: usize = 1 << 24;

    /// The numbers at `at` (`positions_read` of `indices`), shaped like
    /// the positions: on the GPU where the source or the positions lie
    /// there.
    pub fn gathered_at(&self, indices: &CrowTensor, at: &[usize]) -> CrowTensor {
        if let Some(ctx) = Self::gpu_of(&[self, indices])
            && let Some(t) = self.gpu_gathered(ctx, at, &indices.shape)
        {
            return t;
        }
        // (read where the numbers lie: a copy of the whole source had been
        // made at every gather, 32 MB to read three numbers of 4,000,000;
        // Rosetta Code, Facial detection in a photo)
        let src = self.numbers();
        let data: Vec<f64> = at.iter().filter_map(|&p| src.get(p).copied()).collect();
        Self::from_vec(data, indices.shape.clone())
    }

    /// A gather on the GPU, where the source or the positions lie there:
    /// the source read where it lies (laid in order first where it is a
    /// view that is not), the answer left there. None for no positions,
    /// whose answer is the CPU's empty tensor.
    fn gpu_gathered(&self, ctx: &GpuContext, at: &[usize], shape: &[usize]) -> Option<CrowTensor> {
        if at.is_empty() {
            return None;
        }
        let src = match self.data.as_ref() {
            TensorStorage::Gpu(_) if self.is_contiguous() => self.clone(),
            TensorStorage::Gpu(_) => self.gpu_in_order()?,
            TensorStorage::Cpu(_) => self.to_gpu(),
        };
        let (_, buf) = src.gpu_here()?;
        let at: Vec<u32> = at.iter().map(|&p| u32::try_from(p).ok()).collect::<Option<_>>()?;
        let out = gpu::gather(ctx, buf, src.offset, &at)?;
        Some(Self::from_gpu(out, shape.to_vec()))
    }

    /// Where along `axis` each slice's extreme lies (`Reduce::Max` or
    /// `Reduce::Min`: the first place holding it), as positions of the
    /// tensor read in order, found on the GPU where the tensor lies there.
    pub(crate) fn gpu_extreme_places(&self, axis: usize, op: gpu::Reduce) -> Option<GpuBuffer> {
        let (ctx, buf) = self.gpu_here()?;
        gpu::extreme_places(ctx, op, buf, self.offset, &self.shape, &self.strides, axis)
    }

    /// Zeros of `shape` and g's k-th number at the place `at[k]` names
    /// (places the device holds, none named twice), on the GPU where g
    /// lies there: an extreme's gradient along an axis.
    pub(crate) fn gpu_scattered_once(g: &CrowTensor, at: &GpuBuffer, shape: &[usize]) -> Option<CrowTensor> {
        let (ctx, _) = g.gpu_here()?;
        let n = Self::numel(shape);
        if n == 0 || at.count() != g.len() {
            return None;
        }
        let g = if g.is_contiguous() { g.clone() } else { g.gpu_in_order()? };
        let (_, buf) = g.gpu_here()?;
        let out = gpu::scatter_once_at(ctx, buf, g.offset, n, at)?;
        Some(Self::from_gpu(out, shape.to_vec()))
    }

    /// A gather's gradient on the GPU, where `g` lies there: zeros of
    /// `shape`, each number the sum of g's numbers read from it (`at[k]`
    /// the number g's k-th was read from), in the order they were read.
    /// Numbers read at most once — a head's out of a layer's output, the
    /// target's logit — are written where they lie; read more often — an
    /// embedding's rows — each is summed by its own thread over the places
    /// that read it, so the answer is the same at every run.
    pub(crate) fn gpu_scattered(g: &CrowTensor, at: &[usize], shape: &[usize]) -> Option<CrowTensor> {
        let (ctx, _) = g.gpu_here()?;
        let n = Self::numel(shape);
        if n == 0 || at.len() != g.len() {
            return None;
        }
        let g = if g.is_contiguous() { g.clone() } else { g.gpu_in_order()? };
        let (_, buf) = g.gpu_here()?;
        let mut seen = vec![0u64; n.div_ceil(64)];
        let mut once = true;
        for &p in at {
            let word = seen.get_mut(p / 64)?;
            let bit = 1u64 << (p % 64);
            if *word & bit != 0 {
                once = false;
                break;
            }
            *word |= bit;
        }
        let out = if once {
            let at: Vec<u32> = at.iter().map(|&p| u32::try_from(p).ok()).collect::<Option<_>>()?;
            gpu::scatter_once(ctx, buf, g.offset, n, &at)?
        } else {
            // (a counting sort of g's places by the number each was read
            // from, each number's places in the order read)
            let mut starts = vec![0u32; n + 1];
            for &p in at {
                *starts.get_mut(p + 1)? += 1;
            }
            for j in 0..n {
                starts[j + 1] += starts[j];
            }
            let mut next = starts.clone();
            let mut reads = vec![0u32; at.len()];
            for (k, &p) in at.iter().enumerate() {
                let slot = next.get_mut(p)?;
                *reads.get_mut(*slot as usize)? = u32::try_from(k).ok()?;
                *slot += 1;
            }
            gpu::scatter(ctx, buf, g.offset, n, &starts, &reads)?
        };
        Some(Self::from_gpu(out, shape.to_vec()))
    }

    /// A position a tensor of positions holds: a whole number (a tensor's
    /// numbers are floats, so `0.5` would have read position 0).
    pub fn position(i: f64) -> Result<i64, String> {
        if i.fract() == 0.0 && i.abs() < 9_007_199_254_740_992.0 {
            Ok(i as i64)
        } else {
            Err(format!("a position is a whole number, and this is {}", i))
        }
    }

    pub fn gather(&self, indices: &CrowTensor) -> CrowTensor {
        let src = self.numbers();
        let idx = indices.numbers();
        let n = src.len() as i64;
        let data: Vec<f64> = idx.iter().map(|&i| {
            let mut ii = i as i64;
            if ii < 0 { ii += n; }
            assert!(ii >= 0 && ii < n, "gather: index {} out of bounds for tensor of length {}", i as i64, n);
            src[ii as usize]
        }).collect();
        Self::from_vec(data, indices.shape.clone())
    }

    // ── Combining Ops ──────────────────────────────────────────────────

    /// Concatenate two tensors along an axis.
    /// Index along axis 0 of a rank>=2 tensor, yielding a rank-1-lower tensor
    /// (the "element" of a matrix is a row). Negative-index handling is the
    /// caller's job.
    pub fn index0(&self, i: usize) -> CrowTensor {
        assert!(self.ndim() >= 2, "index0 requires rank >= 2");
        assert!(i < self.shape[0], "row index {} out of bounds (rows: {})", i, self.shape[0]);
        let inner_shape: Vec<usize> = self.shape[1..].to_vec();
        let chunk = Self::numel(&inner_shape);
        // (the row copied, not the matrix: `rows` reads each row, and a
        // walk of a matrix's rows had copied the whole matrix per row)
        if self.is_contiguous() && !self.is_gpu() {
            let data = self.numbers();
            return Self::from_vec(data[i * chunk..(i + 1) * chunk].to_vec(), inner_shape);
        }
        // (a transposed matrix's row, or one on the GPU, by its own offset
        // and strides: `numbers` lays the whole tensor in order)
        let row = CrowTensor { data: Arc::clone(&self.data), strides: self.strides[1..].to_vec(), offset: self.offset + i * self.strides[0], shape: inner_shape };
        Self::from_vec(row.to_vec(), row.shape)
    }

    /// Split along axis 0 into element tensors (rows for rank 2).
    pub fn rows(&self) -> Vec<CrowTensor> {
        if self.ndim() <= 1 {
            return self.to_vec().into_iter().map(Self::scalar).collect();
        }
        // (from the GPU once, not once a row)
        let here = self.to_cpu();
        (0..here.shape[0]).map(|i| here.index0(i)).collect()
    }

    /// push[t, x] on a rank-1 tensor: append one element.
    pub fn push_scalar(&self, v: f64) -> Result<CrowTensor, String> {
        if self.ndim() != 1 {
            return Err(format!(
                "shape mismatch — cannot push a scalar onto a rank-{} tensor (push a row instead)",
                self.ndim()
            ));
        }
        let mut data = self.to_vec();
        data.push(v);
        let n = data.len();
        Ok(Self::from_vec(data, vec![n]))
    }

    /// `push[t, x]` given the tensor: the number appended where the tensor
    /// lies when nothing else holds its storage and the storage is this
    /// vector's alone, a new tensor otherwise (`push_scalar`). A loop
    /// building a vector by pushes had copied it at every push — pidigits'
    /// limbs, quadratic in their count.
    pub fn push_scalar_in_place(&mut self, v: f64) -> Result<(), String> {
        if self.shape.len() == 1 && self.strides.first() == Some(&1) && self.offset == 0 {
            let n = self.shape[0];
            if let Some(TensorStorage::Cpu(d)) = Arc::get_mut(&mut self.data)
                && d.len() == n
            {
                d.push(v);
                self.shape[0] = n + 1;
                return Ok(());
            }
        }
        *self = self.push_scalar(v)?;
        Ok(())
    }

    /// push[m, row] on a rank-N tensor: append one element along axis 0.
    /// The row's shape must equal the tensor's inner shape.
    pub fn push_row(&self, row: &CrowTensor) -> Result<CrowTensor, String> {
        if self.ndim() < 2 {
            return Err("shape mismatch — cannot push a row onto a rank-1 tensor (push a scalar, or use stack)".to_string());
        }
        let inner: Vec<usize> = self.shape[1..].to_vec();
        if row.shape() != inner.as_slice() {
            return Err(format!(
                "shape mismatch — cannot append a row of length {} to a tensor with rows of length {}",
                row.len(),
                Self::numel(&inner)
            ));
        }
        let mut data = self.to_vec();
        data.extend_from_slice(&row.to_vec());
        let mut new_shape = self.shape.clone();
        new_shape[0] += 1;
        Ok(Self::from_vec(data, new_shape))
    }

    /// Build a rank-(N+1) tensor from equally shaped element tensors.
    /// Errors on ragged shapes ("all inner arrays must be the same length").
    pub fn from_elements(items: &[CrowTensor]) -> Result<CrowTensor, String> {
        let first_shape = items.first().map(|t| t.shape().to_vec()).unwrap_or_default();
        for t in items {
            if t.shape() != first_shape.as_slice() {
                return Err("all inner arrays must be the same length".to_string());
            }
        }
        let mut shape = vec![items.len()];
        shape.extend_from_slice(&first_shape);
        if let Some(t) = Self::gpu_stacked(items, 0, &shape) {
            return Ok(t);
        }
        let mut data = Vec::with_capacity(items.len() * Self::numel(&first_shape));
        for t in items {
            data.extend_from_slice(&t.to_vec());
        }
        Ok(Self::from_vec(data, shape))
    }

    /// A list of rows as a matrix, as `from_elements` makes it; a list of
    /// none is a matrix of no rows of the shape the program's type states
    /// for a row (`[0, 2]`), so a walk of its rows runs no round —
    /// `from_elements` of none is a vector of no numbers, which a matrix's
    /// reader refused (Rosetta Code, Hopcroft-Karp algorithm).
    pub fn from_rows_shaped(items: &[CrowTensor], row: &[usize]) -> Result<CrowTensor, String> {
        if items.is_empty() && !row.is_empty() {
            let mut shape = vec![0];
            shape.extend_from_slice(row);
            return Ok(Self::from_vec(Vec::new(), shape));
        }
        Self::from_elements(items)
    }

    /// `concat[a, b]`, `concat[a, b, axis]` of tensors: one tensor, or the
    /// reason the two do not join — ranks, an axis, a shape across it (the
    /// kernel asserted them: a panic).
    pub fn try_concat(&self, other: &CrowTensor, axis: i64) -> Result<CrowTensor, String> {
        if self.ndim() != other.ndim() {
            return Err(format!("concat: tensors of {} and {} dimensions do not join", self.ndim(), other.ndim()));
        }
        let ax = usize::try_from(axis).ok().filter(|a| *a < self.ndim().max(1)).ok_or_else(|| format!("concat: axis {} is out of range for a {}D tensor", axis, self.ndim()))?;
        for d in 0..self.ndim() {
            if d != ax && self.shape[d] != other.shape[d] {
                return Err(format!("concat: shapes {:?} and {:?} differ across axis {}", self.shape, other.shape, d));
            }
        }
        Ok(self.concat(other, ax))
    }

    pub fn concat(&self, other: &CrowTensor, axis: usize) -> CrowTensor {
        assert_eq!(self.ndim(), other.ndim(), "concat: tensors must have same number of dimensions");
        assert!(axis < self.ndim(), "concat: axis {} out of range", axis);
        for d in 0..self.ndim() {
            if d != axis {
                assert_eq!(self.shape[d], other.shape[d],
                    "concat: shapes must match on all axes except concat axis (axis {}: {} vs {})", d, self.shape[d], other.shape[d]);
            }
        }
        let mut new_shape = self.shape.clone();
        new_shape[axis] = self.shape[axis] + other.shape[axis];
        if let Some(ctx) = Self::gpu_of(&[self, other]) {
            // (each part laid into the join where it lies on the device)
            let strides = Self::row_major_strides(&new_shape);
            let at = |start: usize| gpu::Layout { offset: start * strides[axis], strides: strides.clone() };
            if let Some(t) = Self::gpu_laid(ctx, &new_shape, &[(self, at(0)), (other, at(self.shape[axis]))]) {
                return t;
            }
        }
        if self.ndim() == 1 {
            let mut data = self.to_vec();
            data.extend_from_slice(&other.to_vec());
            let len = data.len();
            return Self::from_vec(data, vec![len]);
        }
        // General N-D concat
        let out_n = Self::numel(&new_shape);
        let mut data = vec![0.0; out_n];
        let out_strides = Self::row_major_strides(&new_shape);
        let src_a = self.to_vec();
        let src_b = other.to_vec();
        let strides_a = Self::row_major_strides(&self.shape);
        let strides_b = Self::row_major_strides(&other.shape);
        // Copy from self
        for flat in 0..self.len() {
            let mut remaining = flat;
            let mut out_flat = 0;
            for d in 0..self.ndim() {
                let idx = remaining / strides_a[d];
                remaining %= strides_a[d];
                out_flat += idx * out_strides[d];
            }
            data[out_flat] = src_a[flat];
        }
        // Copy from other (offset along concat axis)
        for flat in 0..other.len() {
            let mut remaining = flat;
            let mut out_flat = 0;
            for d in 0..other.ndim() {
                let idx = remaining / strides_b[d];
                remaining %= strides_b[d];
                let out_idx = if d == axis { idx + self.shape[axis] } else { idx };
                out_flat += out_idx * out_strides[d];
            }
            data[out_flat] = src_b[flat];
        }
        Self::from_vec(data, new_shape)
    }

    /// Stack tensors along a new axis. All tensors must have the same shape.
    pub fn stack(tensors: &[CrowTensor], axis: usize) -> CrowTensor {
        assert!(!tensors.is_empty(), "stack: need at least one tensor");
        let base_shape = tensors[0].shape();
        for t in &tensors[1..] {
            assert_eq!(t.shape(), base_shape, "stack: all tensors must have the same shape");
        }
        assert!(axis <= base_shape.len(), "stack: axis {} out of range for ndim {}", axis, base_shape.len());
        // New shape: insert tensors.len() at position axis
        let mut new_shape = base_shape.to_vec();
        new_shape.insert(axis, tensors.len());
        if let Some(t) = Self::gpu_stacked(tensors, axis, &new_shape) {
            return t;
        }
        let mut data = Vec::with_capacity(Self::numel(&new_shape));
        if axis == 0 {
            // Simple: just concatenate all data
            for t in tensors {
                data.extend_from_slice(&t.to_vec());
            }
        } else {
            // General case: interleave
            let out_strides = Self::row_major_strides(&new_shape);
            let base_strides = Self::row_major_strides(base_shape);
            let out_n = Self::numel(&new_shape);
            data.resize(out_n, 0.0);
            for (ti, t) in tensors.iter().enumerate() {
                let src = t.to_vec();
                for flat in 0..t.len() {
                    let mut remaining = flat;
                    let mut out_flat = ti * out_strides[axis];
                    let mut out_dim = 0;
                    for d in 0..base_shape.len() {
                        if out_dim == axis { out_dim += 1; }
                        let idx = remaining / base_strides[d];
                        remaining %= base_strides[d];
                        out_flat += idx * out_strides[out_dim];
                        out_dim += 1;
                    }
                    data[out_flat] = src[flat];
                }
            }
        }
        Self::from_vec(data, new_shape)
    }
}

// ── Display ─────────────────────────────────────────────────────────────

impl std::fmt::Display for CrowTensor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let data = self.to_vec();
        if self.ndim() == 0 {
            // Scalar
            return write!(f, "{}", data[0]);
        }
        // Nested brackets for any rank: [1, 2] / [[1, 2], [3, 4]] / ...
        fn fmt_nested(data: &[f64], shape: &[usize]) -> String {
            if shape.len() == 1 {
                let parts: Vec<String> = data.iter().map(|v| v.to_string()).collect();
                return format!("[{}]", parts.join(", "));
            }
            let chunk: usize = shape[1..].iter().product();
            let parts: Vec<String> = data
                .chunks(chunk.max(1))
                .map(|c| fmt_nested(c, &shape[1..]))
                .collect();
            format!("[{}]", parts.join(", "))
        }
        write!(f, "{}", fmt_nested(&data, &self.shape))
    }
}

impl crate::display::CrowDisplay for CrowTensor {
    fn crow_repr(&self) -> String {
        self.to_string()
    }
}

// ── Equality ────────────────────────────────────────────────────────────

/// Two tensors are equal when they have the same shape and the same numbers.
impl PartialEq for CrowTensor {
    fn eq(&self, other: &Self) -> bool {
        self.shape == other.shape && self.to_vec() == other.to_vec()
    }
}

/// The numbers a list holds, whether it is a tensor, a list of numbers, or a
/// list of lists: `eq` compares numbers and shape, not the representation
/// (an all-numeric array is a tensor only for speed).
pub trait Numbers {
    fn numbers_into(&self, out: &mut Vec<f64>);
    fn shape_into(&self, shape: &mut Vec<usize>);
}

impl Numbers for f64 {
    fn numbers_into(&self, out: &mut Vec<f64>) {
        out.push(*self);
    }
    fn shape_into(&self, _: &mut Vec<usize>) {}
}

impl Numbers for i64 {
    fn numbers_into(&self, out: &mut Vec<f64>) {
        out.push(*self as f64);
    }
    fn shape_into(&self, _: &mut Vec<usize>) {}
}

/// A growing int as the float a tensor would hold it as (its nearest).
impl Numbers for crate::int::Int {
    fn numbers_into(&self, out: &mut Vec<f64>) {
        out.push(self.to_f64());
    }
    fn shape_into(&self, _: &mut Vec<usize>) {}
}

impl Numbers for CrowTensor {
    fn numbers_into(&self, out: &mut Vec<f64>) {
        out.extend(self.to_vec());
    }
    fn shape_into(&self, shape: &mut Vec<usize>) {
        shape.extend_from_slice(&self.shape);
    }
}

impl<T: Numbers> Numbers for Vec<T> {
    fn numbers_into(&self, out: &mut Vec<f64>) {
        for x in self {
            x.numbers_into(out);
        }
    }
    fn shape_into(&self, shape: &mut Vec<usize>) {
        shape.push(self.len());
        if let Some(first) = self.first() {
            first.shape_into(shape);
        }
    }
}

/// One a loop lends its body (`for shape in [[2, 3], [3, 2]]`, a matrix's
/// rows): `z.shape eq shape` there had not built.
impl<T: Numbers> Numbers for &T {
    fn numbers_into(&self, out: &mut Vec<f64>) {
        (**self).numbers_into(out);
    }
    fn shape_into(&self, shape: &mut Vec<usize>) {
        (**self).shape_into(shape);
    }
}

/// `a eq b` for two numeric lists held differently (a list built by `push`
/// against a literal, a list of rows against a matrix).
pub fn numbers_equal<A: Numbers, B: Numbers>(a: &A, b: &B) -> bool {
    let (mut sa, mut sb) = (Vec::new(), Vec::new());
    a.shape_into(&mut sa);
    b.shape_into(&mut sb);
    let (mut na, mut nb) = (Vec::new(), Vec::new());
    a.numbers_into(&mut na);
    b.numbers_into(&mut nb);
    sa == sb && na == nb
}


#[cfg(test)]
pub(crate) mod tests {
    /// A gather and a matrix's row read the numbers they name where they
    /// lie: right from a contiguous tensor and from a transposed one, and a
    /// gather of three numbers costs far less than a copy of the source
    /// (each had copied it whole: 32 MB per gather of 4,000,000)
    #[test]
    fn a_gather_reads_the_numbers_it_names() {
        let m = CrowTensor::from_vec((0..6).map(|x| x as f64).collect(), vec![2, 3]);
        assert_eq!(m.index0(1).to_vec(), vec![3.0, 4.0, 5.0]);
        let t = m.transpose();
        assert_eq!(t.index0(2).to_vec(), vec![2.0, 5.0]);
        let idx = CrowTensor::from_vec(vec![5.0, 0.0, -1.0], vec![3]);
        assert_eq!(m.try_gather(&idx).map(|g| g.to_vec()), Ok(vec![5.0, 0.0, 5.0]));
        assert_eq!(t.try_gather(&idx).map(|g| g.to_vec()), Ok(vec![5.0, 0.0, 5.0]));
        let big = CrowTensor::zeros(vec![1_000_000]);
        let three = CrowTensor::from_vec(vec![0.0, 1.0, 2.0], vec![3]);
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let _ = big.try_gather(&three);
        }
        let gathers = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(big.to_vec());
        }
        let copies = start.elapsed();
        assert!(gathers * 10 < copies, "100 gathers {:?}, 100 copies {:?}", gathers, copies);
    }

    /// A transposed matrix's rows are read where they lie, on the CPU and
    /// from the GPU: a walk of them costs about one copy of the matrix,
    /// where each row had cost one.
    #[test]
    fn a_transposed_matrixs_rows_are_read_where_they_lie() {
        let t = CrowTensor::from_vec((0..1_000_000).map(f64::from).collect(), vec![1000, 1000]).transpose();
        let start = std::time::Instant::now();
        for _ in 0..50 {
            std::hint::black_box(t.to_vec());
        }
        let copies = start.elapsed();
        let start = std::time::Instant::now();
        let rows = t.rows();
        let walk = start.elapsed();
        assert!(walk < copies, "a walk of the rows {:?}, 50 copies of the matrix {:?}", walk, copies);
        assert_eq!((rows.len(), rows[2].shape()), (1000, &[1000][..]));
        assert_eq!(rows[2].to_vec()[..3], [2.0, 1002.0, 2002.0]);
        assert_eq!(t.to_gpu().rows()[999].to_vec(), rows[999].to_vec());
        let three = CrowTensor::from_vec((0..24).map(f64::from).collect(), vec![2, 3, 4]).transpose();
        assert_eq!(three.rows()[1].to_vec(), three.to_vec()[12..]);
        assert_eq!(CrowTensor::from_vec(vec![], vec![0, 3]).transpose().rows()[2].shape(), [0]);
    }

    /// A Poisson mean too large is refused as that, not as one not above 0.
    #[test]
    fn a_poisson_mean_is_refused_for_what_it_is() {
        let refused = |lambda: f64| CrowTensor::poisson(vec![1], lambda).err();
        for low in [0.0, -1.0, f64::NAN] {
            assert_eq!(refused(low).as_deref(), Some("poisson: lambda must be > 0"));
        }
        for high in [1e300, f64::INFINITY] {
            assert_eq!(refused(high).as_deref(), Some("poisson: lambda must be at most 18440000000000000000"));
        }
        assert_eq!(refused(1e19), None);
    }

    /// A number pushed onto a vector nothing else holds grows it where it
    /// lies; one another value shares is copied first, so that value never
    /// sees the push; a matrix is refused as `push_scalar` refuses it.
    #[test]
    fn a_number_pushed_onto_a_vector_nothing_else_holds_grows_it_where_it_lies() {
        let mut t = CrowTensor::from_vec(vec![1.0, 2.0], vec![2]);
        let before = Arc::as_ptr(&t.data);
        t.push_scalar_in_place(3.0).expect("a vector");
        assert_eq!(t.to_vec(), vec![1.0, 2.0, 3.0]);
        assert!(std::ptr::eq(before, Arc::as_ptr(&t.data)), "grown where it lies");
        let shared = t.clone();
        t.push_scalar_in_place(4.0).expect("a vector");
        assert_eq!(shared.to_vec(), vec![1.0, 2.0, 3.0]);
        assert_eq!(t.to_vec(), vec![1.0, 2.0, 3.0, 4.0]);
        let mut m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        assert!(m.push_scalar_in_place(5.0).is_err());
    }


    /// An index outside, and tensors that do not join, are the reason —
    /// the kernels asserted them, a panic in both modes.
    #[test]
    fn a_gather_or_a_concat_that_does_not_fit_is_the_reason() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0, 30.0], vec![3]);
        let far = CrowTensor::from_vec(vec![0.0, 9.0], vec![2]);
        assert_eq!(a.try_gather(&far).map(|_| ()), Err("index 9 is out of range for an array of 3 items".to_string()));
        assert_eq!(a.try_gather(&CrowTensor::from_vec(vec![-1.0], vec![1])).map(|t| t.to_vec()), Ok(vec![30.0]));
        let m = CrowTensor::zeros(vec![2, 2]);
        assert_eq!(a.try_concat(&m, 0).map(|_| ()), Err("concat: tensors of 1 and 2 dimensions do not join".to_string()));
        assert_eq!(m.try_concat(&CrowTensor::zeros(vec![2, 3]), 0).map(|_| ()), Err("concat: shapes [2, 2] and [2, 3] differ across axis 1".to_string()));
        assert_eq!(m.try_concat(&m, 5).map(|_| ()), Err("concat: axis 5 is out of range for a 2D tensor".to_string()));
    }
    use super::*;

    #[test]
    fn numbers_compare_by_value_and_shape_whatever_holds_them() {
        let v = CrowTensor::from_vec(vec![0.0, 60.0], vec![2]);
        assert!(numbers_equal(&vec![0.0f64, 60.0], &v));
        assert!(numbers_equal(&vec![0i64, 60], &v));
        assert!(!numbers_equal(&vec![0.0f64, 61.0], &v));
        assert!(!numbers_equal(&vec![0.0f64], &v));
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        assert!(numbers_equal(&vec![vec![1.0f64, 2.0], vec![3.0, 4.0]], &m));
        assert!(!numbers_equal(&vec![1.0f64, 2.0, 3.0, 4.0], &m));
        // a ragged list is never a matrix
        assert!(!numbers_equal(&vec![vec![1.0f64, 2.0, 3.0], vec![4.0]], &m));
        // two tensors: the same numbers in another shape are not equal
        assert_eq!(m, CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]));
        assert_ne!(m, CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![4]));
        assert!(numbers_equal(&Vec::<f64>::new(), &CrowTensor::from_vec(vec![], vec![0])));
    }

    #[test]
    fn a_tensor_round_trips_through_json() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let j = serde_json::to_value(&t).unwrap();
        assert_eq!(j["shape"], serde_json::json!([2, 3]));
        let back: CrowTensor = serde_json::from_value(j).unwrap();
        assert_eq!(back.shape(), &[2, 3]);
        assert_eq!(back.to_vec(), t.to_vec());
        // a transposed view serializes its values in its own row-major order
        let tt = t.transpose();
        let back2: CrowTensor = serde_json::from_value(serde_json::to_value(&tt).unwrap()).unwrap();
        assert_eq!(back2.shape(), &[3, 2]);
        assert_eq!(back2.to_vec(), tt.to_vec());
    }

    /// The seeded RNG is process-global (`crate::rng`), so tests that draw
    /// random numbers must not overlap: each holds this lock while it runs.
    pub(crate) static RNG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn rng_lock() -> std::sync::MutexGuard<'static, ()> {
        RNG_TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Hold the lock and seed the generator; the guard keeps other random
    /// tests out until the test ends.
    fn seeded(seed: u64) -> std::sync::MutexGuard<'static, ()> {
        let guard = rng_lock();
        crate::rng::set_seed(seed);
        guard
    }

    // ── Creation ────────────────────────────────────────────────────

    #[test]
    fn test_from_vec() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        assert_eq!(t.shape(), &[2, 3]);
        assert_eq!(t.strides(), &[3, 1]);
        assert_eq!(t.ndim(), 2);
        assert_eq!(t.len(), 6);
        assert!(t.is_contiguous());
    }

    #[test]
    fn test_scalar() {
        let t = CrowTensor::scalar(42.0);
        assert_eq!(t.shape(), &[] as &[usize]);
        assert_eq!(t.len(), 1);
        assert_eq!(t.to_vec(), vec![42.0]);
    }

    #[test]
    fn test_zeros() {
        let t = CrowTensor::zeros(vec![2, 3]);
        assert_eq!(t.to_vec(), vec![0.0; 6]);
        assert_eq!(t.shape(), &[2, 3]);
    }

    #[test]
    fn test_ones() {
        let t = CrowTensor::ones(vec![3]);
        assert_eq!(t.to_vec(), vec![1.0, 1.0, 1.0]);
    }

    #[test]
    fn test_full() {
        let t = CrowTensor::full(vec![2, 2], 7.0);
        assert_eq!(t.to_vec(), vec![7.0, 7.0, 7.0, 7.0]);
    }

    #[test]
    fn test_arange() {
        let t = CrowTensor::arange(0.0, 5.0, 1.0);
        assert_eq!(t.to_vec(), vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(t.shape(), &[5]);
    }

    #[test]
    fn test_arange_step() {
        let t = CrowTensor::arange(0.0, 10.0, 2.5);
        assert_eq!(t.to_vec(), vec![0.0, 2.5, 5.0, 7.5]);
    }

    /// A range's numbers are the start and each step from it, as many as lie
    /// before the end, counted before any is made: a step added again and
    /// again drifted (`arange[0.0, 1.0, 0.1]` held an eleventh number,
    /// 0.9999999999999999), and one too small to move the start, 1.0 at
    /// 10^16, was added until the machine's memory ran out.
    #[test]
    fn a_range_counts_its_numbers_and_steps_from_its_start() {
        let r = |a: f64, b: f64, s: f64| CrowTensor::arange(a, b, s).to_vec();
        // (numpy's own)
        assert_eq!(r(0.0, 1.0, 0.1), vec![0.0, 0.1, 0.2, 0.30000000000000004, 0.4, 0.5, 0.6000000000000001, 0.7000000000000001, 0.8, 0.9]);
        assert_eq!(r(0.0, -0.5, -0.1), vec![0.0, -0.1, -0.2, -0.30000000000000004, -0.4]);
        assert_eq!(r(1.0, 0.0, -0.25), vec![1.0, 0.75, 0.5, 0.25]);
        assert_eq!(r(1e16, 1e16 + 10.0, 1.0), [0.0, 0.0, 2.0, 4.0, 4.0, 4.0, 6.0, 8.0, 8.0, 8.0].map(|d| 1e16 + d).to_vec());
        // the end is never one of them, however the last step rounds
        let near = r(1e17, 1e17 + 100.0, 1.0);
        assert!(near.len() == 88 && near.iter().all(|&v| v < 1e17 + 100.0), "{:?}", near);
        // nothing before the end, and arguments that are no number
        assert!(r(1.0, 0.0, 1.0).is_empty() && r(0.0, 1.0, -1.0).is_empty() && r(2.0, 2.0, 1.0).is_empty());
        assert!(r(f64::NAN, 1.0, 1.0).is_empty() && r(0.0, f64::NAN, 1.0).is_empty() && r(0.0, 1.0, f64::NAN).is_empty());
        assert_eq!(r(0.0, 1.0, f64::INFINITY), vec![0.0]);
        assert_eq!(r(0.0, 1e-300, 1e300), vec![0.0]);
    }

    #[test]
    fn test_linspace() {
        let t = CrowTensor::linspace(0.0, 1.0, 5);
        assert_eq!(t.len(), 5);
        assert!((t.get_flat(0) - 0.0).abs() < 1e-10);
        assert!((t.get_flat(4) - 1.0).abs() < 1e-10);
        assert!((t.get_flat(2) - 0.5).abs() < 1e-10);
    }

    #[test]
    fn test_eye() {
        let t = CrowTensor::eye(3);
        assert_eq!(t.shape(), &[3, 3]);
        assert_eq!(
            t.to_vec(),
            vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn test_diag_from_1d() {
        let v = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let d = CrowTensor::diag(&v).expect("a vector has a diagonal matrix");
        assert_eq!(d.shape(), &[3, 3]);
        assert_eq!(
            d.to_vec(),
            vec![1.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 3.0]
        );
    }

    #[test]
    fn test_diag_from_2d() {
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0], vec![3, 3]);
        let d = CrowTensor::diag(&m).expect("a matrix has a diagonal");
        assert_eq!(d.shape(), &[3]);
        assert_eq!(d.to_vec(), vec![1.0, 5.0, 9.0]);
    }

    // ── Views & Reshaping ───────────────────────────────────────────

    #[test]
    fn test_transpose() {
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let t = m.transpose();
        assert_eq!(t.shape(), &[3, 2]);
        assert_eq!(t.to_vec(), vec![1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
        assert!(!t.is_contiguous());
        // Original unchanged
        assert_eq!(m.to_vec(), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn test_transpose_shares_data() {
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        let t = m.transpose();
        // Both point to the same Arc
        assert!(Arc::ptr_eq(&m.data, &t.data));
    }

    #[test]
    fn test_reshape() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let r = t.reshape(vec![3, 2]);
        assert_eq!(r.shape(), &[3, 2]);
        assert_eq!(r.to_vec(), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn test_flatten() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        let f = t.flatten();
        assert_eq!(f.shape(), &[4]);
        assert_eq!(f.to_vec(), vec![1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn test_slice() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        // Slice first row
        let s = t.slice(0, 0, 1);
        assert_eq!(s.shape(), &[1, 3]);
        assert_eq!(s.to_vec(), vec![1.0, 2.0, 3.0]);
        // Slice shares data
        assert!(Arc::ptr_eq(&t.data, &s.data));
    }

    #[test]
    fn test_to_contiguous() {
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let t = m.transpose();
        assert!(!t.is_contiguous());
        let c = t.to_contiguous();
        assert!(c.is_contiguous());
        assert_eq!(c.to_vec(), vec![1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
    }

    // ── Element-wise ops ────────────────────────────────────────────

    #[test]
    fn test_add() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![4.0, 5.0, 6.0], vec![3]);
        assert_eq!(a.add(&b).to_vec(), vec![5.0, 7.0, 9.0]);
    }

    #[test]
    fn test_sub() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0], vec![2]);
        let b = CrowTensor::from_vec(vec![3.0, 7.0], vec![2]);
        assert_eq!(a.sub(&b).to_vec(), vec![7.0, 13.0]);
    }

    #[test]
    fn test_mul() {
        let a = CrowTensor::from_vec(vec![2.0, 3.0], vec![2]);
        let b = CrowTensor::from_vec(vec![4.0, 5.0], vec![2]);
        assert_eq!(a.mul(&b).to_vec(), vec![8.0, 15.0]);
    }

    #[test]
    fn test_div() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0], vec![2]);
        let b = CrowTensor::from_vec(vec![2.0, 5.0], vec![2]);
        assert_eq!(a.div(&b).to_vec(), vec![5.0, 4.0]);
    }

    #[test]
    fn test_neg() {
        let a = CrowTensor::from_vec(vec![1.0, -2.0, 3.0], vec![3]);
        assert_eq!(a.neg().to_vec(), vec![-1.0, 2.0, -3.0]);
    }

    #[test]
    fn test_add_scalar() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        assert_eq!(a.add_scalar(10.0).to_vec(), vec![11.0, 12.0, 13.0]);
    }

    #[test]
    fn test_mul_scalar() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        assert_eq!(a.mul_scalar(2.0).to_vec(), vec![2.0, 4.0, 6.0]);
    }

    #[test]
    fn test_broadcast_add() {
        // [3, 1] + [1, 4] → [3, 4]
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3, 1]);
        let b = CrowTensor::from_vec(vec![10.0, 20.0, 30.0, 40.0], vec![1, 4]);
        let c = a.add(&b);
        assert_eq!(c.shape(), &[3, 4]);
        assert_eq!(
            c.to_vec(),
            vec![11.0, 21.0, 31.0, 41.0, 12.0, 22.0, 32.0, 42.0, 13.0, 23.0, 33.0, 43.0]
        );
    }

    #[test]
    fn test_broadcast_scalar() {
        // [3] + scalar → [3]
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::scalar(10.0);
        let c = a.add(&b);
        assert_eq!(c.shape(), &[3]);
        assert_eq!(c.to_vec(), vec![11.0, 12.0, 13.0]);
    }

    #[test]
    fn test_exp_log_roundtrip() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let result = a.exp().log();
        for (i, v) in result.to_vec().iter().enumerate() {
            assert!((v - a.get_flat(i)).abs() < 1e-10);
        }
    }

    // ── Reductions ──────────────────────────────────────────────────

    #[test]
    fn test_sum() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![4]);
        assert_eq!(t.sum(), 10.0);
    }

    #[test]
    fn test_mean() {
        let t = CrowTensor::from_vec(vec![2.0, 4.0, 6.0], vec![3]);
        assert_eq!(t.mean(), 4.0);
    }

    #[test]
    fn test_max_min() {
        let t = CrowTensor::from_vec(vec![3.0, 1.0, 4.0, 1.0, 5.0], vec![5]);
        assert_eq!(t.max(), 5.0);
        assert_eq!(t.min(), 1.0);
    }

    #[test]
    fn test_sum_axis() {
        // [[1, 2, 3], [4, 5, 6]] → sum axis 0 → [5, 7, 9]
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let s = t.sum_axis(0);
        assert_eq!(s.shape(), &[3]);
        assert_eq!(s.to_vec(), vec![5.0, 7.0, 9.0]);
    }

    #[test]
    fn test_sum_axis_1() {
        // [[1, 2, 3], [4, 5, 6]] → sum axis 1 → [6, 15]
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let s = t.sum_axis(1);
        assert_eq!(s.shape(), &[2]);
        assert_eq!(s.to_vec(), vec![6.0, 15.0]);
    }

    #[test]
    fn test_mean_axis() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![2, 3]);
        let m = t.mean_axis(0);
        assert_eq!(m.shape(), &[3]);
        assert_eq!(m.to_vec(), vec![2.5, 3.5, 4.5]);
    }

    #[test]
    fn test_prod() {
        let t = CrowTensor::from_vec(vec![2.0, 3.0, 4.0], vec![3]);
        assert_eq!(t.prod(), 24.0);
    }

    #[test]
    fn test_prod_empty() {
        let t = CrowTensor::from_vec(vec![], vec![0]);
        assert_eq!(t.prod(), 1.0); // empty product is 1
    }

    #[test]
    fn test_argmax() {
        let t = CrowTensor::from_vec(vec![1.0, 5.0, 3.0, 2.0], vec![4]);
        assert_eq!(t.argmax(), 1);
    }

    #[test]
    fn test_argmin() {
        let t = CrowTensor::from_vec(vec![3.0, 1.0, 4.0, 1.5], vec![4]);
        assert_eq!(t.argmin(), 1);
    }

    #[test]
    fn test_argmax_first_occurrence() {
        // When multiple elements share the max, return first index
        let t = CrowTensor::from_vec(vec![5.0, 5.0, 3.0], vec![3]);
        assert_eq!(t.argmax(), 0);
    }

    #[test]
    fn test_max_axis() {
        // [[1, 5, 3], [4, 2, 6]] → max axis 0 → [4, 5, 6]
        let t = CrowTensor::from_vec(vec![1.0, 5.0, 3.0, 4.0, 2.0, 6.0], vec![2, 3]);
        let r = t.max_axis(0);
        assert_eq!(r.shape(), &[3]);
        assert_eq!(r.to_vec(), vec![4.0, 5.0, 6.0]);
    }

    #[test]
    fn test_min_axis() {
        let t = CrowTensor::from_vec(vec![1.0, 5.0, 3.0, 4.0, 2.0, 6.0], vec![2, 3]);
        let r = t.min_axis(0);
        assert_eq!(r.shape(), &[3]);
        assert_eq!(r.to_vec(), vec![1.0, 2.0, 3.0]);
    }

    #[test]
    fn test_prod_axis() {
        // [[2, 3], [4, 5]] → prod axis 0 → [8, 15]
        let t = CrowTensor::from_vec(vec![2.0, 3.0, 4.0, 5.0], vec![2, 2]);
        let r = t.prod_axis(0);
        assert_eq!(r.shape(), &[2]);
        assert_eq!(r.to_vec(), vec![8.0, 15.0]);
    }

    #[test]
    fn test_sort() {
        let t = CrowTensor::from_vec(vec![3.0, 1.0, 4.0, 1.0, 5.0], vec![5]);
        let s = t.sort();
        assert_eq!(s.to_vec(), vec![1.0, 1.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn test_argsort() {
        let t = CrowTensor::from_vec(vec![3.0, 1.0, 4.0, 1.0, 5.0], vec![5]);
        let s = t.argsort();
        assert_eq!(s.to_vec(), vec![1.0, 3.0, 0.0, 2.0, 4.0]);
    }

    #[test]
    fn test_topk() {
        let t = CrowTensor::from_vec(vec![3.0, 1.0, 4.0, 1.0, 5.0], vec![5]);
        let top = t.topk(3);
        assert_eq!(top.to_vec(), vec![5.0, 4.0, 3.0]);
        assert_eq!(top.shape(), &[3]);
    }

    #[test]
    fn test_unique() {
        let t = CrowTensor::from_vec(vec![3.0, 1.0, 4.0, 1.0, 3.0], vec![5]);
        let u = t.unique();
        assert_eq!(u.to_vec(), vec![1.0, 3.0, 4.0]);
        assert_eq!(u.shape(), &[3]);
    }

    #[test]
    fn test_where_cond() {
        let cond = CrowTensor::from_vec(vec![1.0, 0.0, 1.0, 0.0], vec![4]);
        let a = CrowTensor::from_vec(vec![10.0, 20.0, 30.0, 40.0], vec![4]);
        let b = CrowTensor::from_vec(vec![100.0, 200.0, 300.0, 400.0], vec![4]);
        let r = cond.where_cond(&a, &b);
        assert_eq!(r.to_vec(), vec![10.0, 200.0, 30.0, 400.0]);
    }

    #[test]
    fn test_cumsum() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![4]);
        let r = t.cumsum();
        assert_eq!(r.to_vec(), vec![1.0, 3.0, 6.0, 10.0]);
    }

    #[test]
    fn test_cumprod() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![4]);
        let r = t.cumprod();
        assert_eq!(r.to_vec(), vec![1.0, 2.0, 6.0, 24.0]);
    }

    #[test]
    fn test_concat_1d() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![4.0, 5.0], vec![2]);
        let r = a.concat(&b, 0);
        assert_eq!(r.to_vec(), vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(r.shape(), &[5]);
    }

    #[test]
    fn test_concat_2d() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        let b = CrowTensor::from_vec(vec![5.0, 6.0], vec![1, 2]);
        let r = a.concat(&b, 0);
        assert_eq!(r.shape(), &[3, 2]);
        assert_eq!(r.to_vec(), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn test_stack_1d() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![4.0, 5.0, 6.0], vec![3]);
        let r = CrowTensor::stack(&[a, b], 0);
        assert_eq!(r.shape(), &[2, 3]);
        assert_eq!(r.to_vec(), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }

    #[test]
    fn test_stack_axis1() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![4.0, 5.0, 6.0], vec![3]);
        let r = CrowTensor::stack(&[a, b], 1);
        assert_eq!(r.shape(), &[3, 2]);
        assert_eq!(r.to_vec(), vec![1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
    }

    // ===== Broadcasting tests =====

    #[test]
    fn test_broadcast_add_3x1_1x4() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3, 1]);
        let b = CrowTensor::from_vec(vec![10.0, 20.0, 30.0, 40.0], vec![1, 4]);
        let r = a.add(&b);
        assert_eq!(r.shape(), &[3, 4]);
        assert_eq!(r.to_vec(), vec![11.0, 21.0, 31.0, 41.0, 12.0, 22.0, 32.0, 42.0, 13.0, 23.0, 33.0, 43.0]);
    }

    #[test]
    fn test_broadcast_mul_1d_2d() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0], vec![2, 3]);
        let r = a.mul(&b);
        assert_eq!(r.shape(), &[2, 3]);
        assert_eq!(r.to_vec(), vec![10.0, 40.0, 90.0, 40.0, 100.0, 180.0]);
    }

    // ===== Advanced indexing (gather) tests =====

    #[test]
    fn test_gather_basic() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0, 30.0, 40.0, 50.0], vec![5]);
        let idx = CrowTensor::from_vec(vec![0.0, 2.0, 4.0], vec![3]);
        let r = a.gather(&idx);
        assert_eq!(r.to_vec(), vec![10.0, 30.0, 50.0]);
        assert_eq!(r.shape(), &[3]);
    }

    #[test]
    fn test_gather_negative_index() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0, 30.0], vec![3]);
        let idx = CrowTensor::from_vec(vec![-1.0, -2.0], vec![2]);
        let r = a.gather(&idx);
        assert_eq!(r.to_vec(), vec![30.0, 20.0]);
    }

    #[test]
    fn test_gather_repeated_indices() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0, 30.0], vec![3]);
        let idx = CrowTensor::from_vec(vec![0.0, 0.0, 1.0, 1.0], vec![4]);
        let r = a.gather(&idx);
        assert_eq!(r.to_vec(), vec![10.0, 10.0, 20.0, 20.0]);
    }

    #[test]
    #[should_panic(expected = "gather: index")]
    fn test_gather_out_of_bounds() {
        let a = CrowTensor::from_vec(vec![10.0, 20.0, 30.0], vec![3]);
        let idx = CrowTensor::from_vec(vec![5.0], vec![1]);
        let _ = a.gather(&idx);
    }


    #[test]
    fn test_broadcast_scalar_tensor() {
        let a = CrowTensor::from_vec(vec![5.0], vec![1]);
        let b = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let r = a.add(&b);
        assert_eq!(r.shape(), &[3]);
        assert_eq!(r.to_vec(), vec![6.0, 7.0, 8.0]);
    }

    #[test]
    #[should_panic(expected = "broadcast: incompatible shapes")]
    fn test_broadcast_incompatible() {
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![1.0, 2.0], vec![2]);
        let _ = a.add(&b);
    }






    // ── Display ─────────────────────────────────────────────────────

    #[test]
    fn test_display_1d() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        assert_eq!(format!("{t}"), "[1, 2, 3]");
    }

    #[test]
    fn test_display_scalar() {
        let t = CrowTensor::scalar(42.0);
        assert_eq!(format!("{t}"), "42");
    }

    // ── Edge cases ──────────────────────────────────────────────────

    #[test]
    fn test_empty_tensor() {
        let t = CrowTensor::zeros(vec![0]);
        assert!(t.is_empty());
        assert_eq!(t.len(), 0);
    }

    #[test]
    #[should_panic(expected = "data length")]
    fn test_from_vec_shape_mismatch() {
        CrowTensor::from_vec(vec![1.0, 2.0], vec![3]);
    }

    #[test]
    #[should_panic(expected = "transpose: need at least 2")]
    fn test_transpose_1d_panics() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        t.transpose();
    }

    #[test]
    #[should_panic(expected = "reshape: cannot reshape")]
    fn test_reshape_mismatch() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        t.reshape(vec![2, 2]);
    }

    // ── Rand ────────────────────────────────────────────────────────

    #[test]
    fn test_rand() {
        let _rng = rng_lock();
        let t = CrowTensor::rand(vec![100]);
        assert_eq!(t.shape(), &[100]);
        assert_eq!(t.len(), 100);
        // All values in [0, 1)
        for v in t.to_vec() {
            assert!(v >= 0.0 && v < 1.0);
        }
    }

    #[test]
    fn test_rand_range() {
        let _rng = rng_lock();
        let t = CrowTensor::rand_range(vec![100], 5.0, 10.0);
        for v in t.to_vec() {
            assert!(v >= 5.0 && v < 10.0);
        }
    }

    #[test]
    fn test_rand_2d_shape() {
        let _rng = rng_lock();
        let t = CrowTensor::rand(vec![3, 4]);
        assert_eq!(t.shape(), &[3, 4]);
        assert_eq!(t.len(), 12);
    }

    #[test]
    fn test_gpu_flag_default_off() {
        // GPU flag should be off by default — tensors created on CPU
        gpu::set_gpu_enabled(false);
        let t = CrowTensor::zeros(vec![4]);
        assert!(!t.is_gpu());
    }

    #[test]
    fn test_maybe_to_gpu_when_disabled() {
        gpu::set_gpu_enabled(false);
        let t = CrowTensor::ones(vec![3]);
        // maybe_to_gpu should be a no-op when flag is off
        let t2 = t.clone().maybe_to_gpu();
        assert!(!t2.is_gpu());
        assert_eq!(t2.to_vec(), vec![1.0, 1.0, 1.0]);
    }

    #[test]
    fn test_gpu_binary_fallback_cpu() {
        // When both tensors are on CPU, binary ops should work normally
        gpu::set_gpu_enabled(false);
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = CrowTensor::from_vec(vec![4.0, 5.0, 6.0], vec![3]);
        let c = a.add(&b);
        assert_eq!(c.to_vec(), vec![5.0, 7.0, 9.0]);
    }

    #[test]
    fn test_gpu_unary_fallback_cpu() {
        gpu::set_gpu_enabled(false);
        let a = CrowTensor::from_vec(vec![-1.0, 2.0, -3.0], vec![3]);
        let b = a.neg();
        assert_eq!(b.to_vec(), vec![1.0, -2.0, 3.0]);
        let c = a.abs();
        assert_eq!(c.to_vec(), vec![1.0, 2.0, 3.0]);
    }

    #[test]
    fn test_gpu_scalar_fallback_cpu() {
        gpu::set_gpu_enabled(false);
        let a = CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        let b = a.add_scalar(10.0);
        assert_eq!(b.to_vec(), vec![11.0, 12.0, 13.0]);
        let c = a.mul_scalar(2.0);
        assert_eq!(c.to_vec(), vec![2.0, 4.0, 6.0]);
    }

    // ===== Layer 3: Random & Distributions =====

    #[test]
    fn test_seed_reproducibility() {
        let _rng = seeded(42);
        let a = CrowTensor::rand(vec![5]);
        crate::rng::set_seed(42);
        let b = CrowTensor::rand(vec![5]);
        assert_eq!(a.to_vec(), b.to_vec(), "same seed should give same values");
        crate::rng::clear_seed();
    }

    #[test]
    fn test_poisson_shape() {
        let _rng = seeded(7);
        let t = CrowTensor::poisson(vec![10], 3.5).expect("its parameters are good");
        assert_eq!(t.shape, vec![10]);
        // All values should be non-negative integers
        for v in t.to_vec() {
            assert!(v >= 0.0 && v == v.floor(), "expected non-negative int, got {}", v);
        }
        crate::rng::clear_seed();
    }

    #[test]
    fn test_bernoulli_values() {
        let _rng = seeded(123);
        let t = CrowTensor::bernoulli(vec![20], 0.5).expect("its parameters are good");
        assert_eq!(t.shape, vec![20]);
        for v in t.to_vec() {
            assert!(v == 0.0 || v == 1.0, "expected 0.0 or 1.0, got {}", v);
        }
        crate::rng::clear_seed();
    }

    #[test]
    fn test_shuffle_preserves_elements() {
        let _rng = seeded(1);
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0], vec![5]);
        let s = t.shuffle();
        let mut sv = s.to_vec();
        sv.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(sv, vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        crate::rng::clear_seed();
    }

    #[test]
    fn test_choice_subset() {
        let _rng = seeded(2);
        let t = CrowTensor::from_vec(vec![10.0, 20.0, 30.0, 40.0, 50.0], vec![5]);
        let c = t.choice(3);
        assert_eq!(c.shape, vec![3]);
        let orig = t.to_vec();
        for v in c.to_vec() {
            assert!(orig.contains(&v), "choice value {} not in original", v);
        }
        crate::rng::clear_seed();
    }

    #[test]
    fn test_permutation_range() {
        let _rng = seeded(3);
        let p = CrowTensor::permutation(5);
        assert_eq!(p.shape, vec![5]);
        let mut vals = p.to_vec();
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(vals, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
        crate::rng::clear_seed();
    }

    // ── log2 / log10 ───────────────────────────────────────────────────

    #[test]
    fn test_log2() {
        let t = CrowTensor::from_vec(vec![1.0, 2.0, 4.0, 8.0], vec![4]);
        let r = t.log2();
        let v = r.to_vec();
        assert!((v[0] - 0.0).abs() < 1e-12);
        assert!((v[1] - 1.0).abs() < 1e-12);
        assert!((v[2] - 2.0).abs() < 1e-12);
        assert!((v[3] - 3.0).abs() < 1e-12);
    }

    #[test]
    fn test_log10() {
        let t = CrowTensor::from_vec(vec![1.0, 10.0, 100.0, 1000.0], vec![4]);
        let r = t.log10();
        let v = r.to_vec();
        assert!((v[0] - 0.0).abs() < 1e-12);
        assert!((v[1] - 1.0).abs() < 1e-12);
        assert!((v[2] - 2.0).abs() < 1e-12);
        assert!((v[3] - 3.0).abs() < 1e-12);
    }

    /// A NaN a tensor holds is its `min` and `max`, along an axis too, as
    /// numpy's (it had been passed over, while `sum` carried it); a tensor
    /// of no numbers has neither, and `math::min`/`max` say so.
    #[test]
    fn a_nan_is_the_extreme_and_nothing_has_none() {
        let t = CrowTensor::from_vec(vec![1.0, f64::NAN, 3.0], vec![3]);
        assert!(t.max().is_nan() && t.min().is_nan());
        let strided = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, f64::NAN], vec![2, 2]).transpose();
        assert!(strided.max().is_nan());
        let m = CrowTensor::from_vec(vec![1.0, 2.0, 3.0, f64::NAN], vec![2, 2]);
        let rows = m.max_axis(1).to_vec();
        assert_eq!(rows[0], 2.0);
        assert!(rows[1].is_nan());
        assert!(crate::core::max_floats(2.0, f64::NAN).is_nan() && crate::core::min_floats(f64::NAN, 2.0).is_nan());
        let none = CrowTensor::from_vec(vec![], vec![0]);
        assert_eq!(crate::math::max(&none), Err("max of nothing: an empty tensor has no largest number".to_string()));
        assert!(crate::math::min(&none).is_err());
        let no_cols = CrowTensor::from_vec(vec![], vec![2, 0]);
        assert!(crate::math::max_axis(&no_cols, 1).is_err());
        assert_eq!(crate::math::max(&CrowTensor::from_vec(vec![4.0, 2.0], vec![2])), Ok(4.0));
    }

    /// Numbers in order put a NaN last, as the core `sort` and numpy do, and
    /// the largest of numbers one of which is NaN is that NaN, where it
    /// lies: `argmax` had answered another's place (`max` answers NaN), and
    /// `argsort`, `topk` and `unique` an order that depended on where the
    /// NaN stood, or a stop in Rust's words past twenty numbers.
    #[test]
    fn a_nan_has_one_place_in_every_order() {
        let nan = f64::NAN;
        let t = |v: &[f64]| CrowTensor::from_vec(v.to_vec(), vec![v.len()]);
        let same = |a: Vec<f64>, b: &[f64]| assert!(a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x == y || (x.is_nan() && y.is_nan())), "{:?} against {:?}", a, b);
        for v in [[1.0, nan, 2.0], [nan, 1.0, 2.0], [2.0, 1.0, nan]] {
            let at = v.iter().position(|x| x.is_nan()).expect("one");
            assert_eq!((t(&v).argmax(), t(&v).argmin()), (at, at), "{:?}", v);
        }
        assert_eq!((t(&[1.0, 3.0, 3.0, 0.0, 0.0]).argmax(), t(&[1.0, 3.0, 3.0, 0.0, 0.0]).argmin()), (1, 3));
        same(t(&[3.0, nan, 1.0, 2.0]).argsort().to_vec(), &[2.0, 3.0, 0.0, 1.0]);
        same(t(&[3.0, nan, 1.0, 2.0]).sort().to_vec(), &[1.0, 2.0, 3.0, nan]);
        same(t(&[3.0, nan, 1.0, 2.0]).topk(2).to_vec(), &[nan, 3.0]);
        same(t(&[3.0, nan, 1.0, nan, 2.0, 1.0]).unique().to_vec(), &[1.0, 2.0, 3.0, nan]);
        // enough of them that Rust's sort checks the order it is given
        let many: Vec<f64> = (0..200).map(|i| if i % 3 == 0 { nan } else { ((i * 37) % 101) as f64 }).collect();
        let order = t(&many).argsort().to_vec();
        let sorted: Vec<f64> = order.iter().map(|&i| many[i as usize]).collect();
        let whole = sorted.iter().take_while(|x| !x.is_nan()).count();
        assert_eq!(whole, many.iter().filter(|x| !x.is_nan()).count());
        assert!(sorted[..whole].windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(t(&many).topk(200).to_vec().iter().filter(|x| x.is_nan()).count(), 200 - whole);
        assert_eq!(t(&many).unique().to_vec().iter().filter(|x| x.is_nan()).count(), 1);
    }

    /// `clip` keeps a NaN, as numpy's and PyTorch's do: it had answered the
    /// lower bound, a number the data never held.
    #[test]
    fn clip_keeps_a_nan() {
        let t = CrowTensor::from_vec(vec![-1.0, f64::NAN, 0.5, 2.0, f64::INFINITY], vec![5]);
        for (lo, hi, want) in [(0.0, 1.0, [0.0, 0.5, 1.0, 1.0]), (0.0, f64::INFINITY, [0.0, 0.5, 2.0, f64::INFINITY]), (f64::NEG_INFINITY, 1.0, [-1.0, 0.5, 1.0, 1.0])] {
            let c = t.clip(lo, hi).to_vec();
            assert!(c[1].is_nan(), "clip to {lo}..{hi}: {:?}", c);
            assert_eq!([c[0], c[2], c[3], c[4]], want);
        }
    }

    // ── gamma_dist ──────────────────────────────────────────────────────

    #[test]
    fn test_gamma_dist_shape_and_positive() {
        let _rng = seeded(42);
        let t = CrowTensor::gamma_dist(vec![100], 2.0, 1.0).expect("its parameters are good");
        assert_eq!(t.shape, vec![100]);
        // Gamma(alpha, beta) values should all be positive
        assert!(t.to_vec().iter().all(|&x| x > 0.0));
        crate::rng::clear_seed();
    }

    /// β is the rate: the mean is α/β, and `gamma_dist[1, λ]` is
    /// `exponential[λ]`'s distribution (β had been a scale, the mean α·β).
    #[test]
    fn gamma_dists_beta_is_a_rate() {
        let _rng = seeded(7);
        let n = 20_000;
        let g = CrowTensor::gamma_dist(vec![n], 2.0, 4.0).expect("its parameters are good").to_vec();
        let mean = g.iter().sum::<f64>() / n as f64;
        // (α/β = 0.5, its standard error √(α)/β/√n ≈ 0.0025)
        assert!((mean - 0.5).abs() < 0.02, "the mean of Gamma(2, rate 4) is 0.5, got {}", mean);
        let e = CrowTensor::gamma_dist(vec![n], 1.0, 3.0).expect("its parameters are good").to_vec();
        let x = CrowTensor::exponential(vec![n], 3.0).expect("its parameter is good").to_vec();
        let (me, mx) = (e.iter().sum::<f64>() / n as f64, x.iter().sum::<f64>() / n as f64);
        assert!((me - mx).abs() < 0.02 && (me - 1.0 / 3.0).abs() < 0.02, "Gamma(1, rate 3) is Exp(3): {} and {}", me, mx);
        assert!(CrowTensor::gamma_dist(vec![1], 2.0, 0.0).is_err());
        assert!(CrowTensor::gamma_dist(vec![1], 2.0, -1.0).is_err());
        crate::rng::clear_seed();
    }

    // ── beta_dist ───────────────────────────────────────────────────────

    #[test]
    fn test_beta_dist_shape_and_range() {
        let _rng = seeded(42);
        let t = CrowTensor::beta_dist(vec![100], 2.0, 5.0).expect("its parameters are good");
        assert_eq!(t.shape, vec![100]);
        // Beta values should be in (0, 1)
        assert!(t.to_vec().iter().all(|&x| x > 0.0 && x < 1.0));
        crate::rng::clear_seed();
    }

    // ── exponential ─────────────────────────────────────────────────────

    #[test]
    fn test_exponential_shape_and_positive() {
        let _rng = seeded(42);
        let t = CrowTensor::exponential(vec![100], 1.5).expect("its parameters are good");
        assert_eq!(t.shape, vec![100]);
        // Exponential values should all be positive
        assert!(t.to_vec().iter().all(|&x| x > 0.0));
        crate::rng::clear_seed();
    }

    #[test]
    fn test_exponential_2d() {
        let _rng = seeded(42);
        let t = CrowTensor::exponential(vec![3, 4], 1.0).expect("its parameters are good");
        assert_eq!(t.shape, vec![3, 4]);
        assert_eq!(t.to_vec().len(), 12);
        crate::rng::clear_seed();
    }
}