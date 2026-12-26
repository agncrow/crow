//! The collection builtins, once: `range`, `push`, `pop`, `reverse`,
//! `concat`, `slice`, `sort`, `set`, `del`. The interpreter unwraps its
//! dynamic value and calls these; the compiled program calls them
//! directly. Each takes the collection by value, so a caller that has
//! moved a uniquely held collection in gets its work done in place, and
//! a caller that cloned first paid exactly what it would have anyway.
//! The edge cases (clamped slices, empty pops, downward ranges) live
//! here and nowhere else — `core-runtime-builtins.md`.

use std::collections::BTreeMap;

use rand::RngExt;

/// A number where an int is taken by a function written in Crow (`randn[2.5]`):
/// its whole part toward zero, as every row that takes an int reads one.
pub fn truncated(x: f64) -> i64 {
    x as i64
}

/// The sizes a call of a function written in Crow is handed (`randn[2,
/// n]`), gathered as the one list its parameter takes: the lowering's, where
/// one of them can fail, so the call hands that failure on as any call does.
pub fn sizes(sizes: &[i64]) -> Vec<i64> {
    sizes.to_vec()
}

/// `range[stop]`, `range[start, stop]`, `range[start, stop, step]`: the
/// ints from `start` up to (or, with a negative step, down to) `stop`,
/// exclusive. A zero step is refused.
pub fn range(start: i64, stop: i64, step: i64) -> Result<Vec<i64>, String> {
    if step == 0 {
        return Err("range[] step cannot be zero".to_string());
    }
    // (its items counted first: a range past what a machine holds is
    // refused, where it had grown until the memory ran out)
    let span = if step > 0 { stop as i128 - start as i128 } else { start as i128 - stop as i128 };
    let count = if span <= 0 { 0 } else { ((span + step.unsigned_abs() as i128 - 1) / step.unsigned_abs() as i128) as u128 };
    if count > crate::stops::MOST as u128 {
        return Err(format!("range: a size too large to hold ({} items; at most {})", count, crate::stops::MOST));
    }
    let mut out = Vec::with_capacity(count as usize);
    let mut i = start;
    // a step past the last int ends the range: its next value would be
    // beyond `stop` too
    if step > 0 {
        while i < stop {
            out.push(i);
            let Some(next) = i.checked_add(step) else { break };
            i = next;
        }
    } else {
        while i > stop {
            out.push(i);
            let Some(next) = i.checked_add(step) else { break };
            i = next;
        }
    }
    Ok(out)
}

/// `m.key` / `m[key]`: the value, or the words both modes stop with.
pub fn map_key<K: Ord + std::fmt::Display, T: Clone>(m: &std::collections::BTreeMap<K, T>, key: &K) -> Result<T, String> {
    crate::stops::key(m, key).cloned()
}

/// `push[arr, x]`: the array with `x` at the end.
pub fn push<T>(mut v: Vec<T>, x: T) -> Vec<T> {
    v.push(x);
    v
}

/// `pop[arr]`: the array without its last element; an empty array stays
/// empty (a total function, like `slice`).
pub fn pop<T>(mut v: Vec<T>) -> Vec<T> {
    v.pop();
    v
}

/// `reverse[arr]`.
pub fn reverse<T>(mut v: Vec<T>) -> Vec<T> {
    v.reverse();
    v
}

/// `concat[a, b]` for arrays: `a` followed by `b`.
pub fn concat<T: Clone>(mut a: Vec<T>, b: &[T]) -> Vec<T> {
    a.extend_from_slice(b);
    a
}

/// Where a slice's two positions lie in a sequence of `n`: each counted
/// from the end when negative (`-1` before the last, as `xs[-1]` is the
/// last and a bytes' slice counts), then clamped to `0..=n` — so `slice[xs,
/// 0, -1]` is all but the last, and `slice[xs, -2, len[xs]]` the last two.
/// (A negative end had been taken as 0: `slice[xs, 0, -1]` was empty.)
pub fn slice_bounds(start: i64, end: i64, n: usize) -> (usize, usize) {
    let n = n as i64;
    let at = |i: i64| (if i < 0 { i.saturating_add(n) } else { i }).clamp(0, n) as usize;
    (at(start), at(end))
}

/// `slice[arr, start, end]`: the elements from `start` to `end`
/// exclusive (`slice_bounds`), empty when `start` is not before `end`.
/// Never out of range.
pub fn slice<T: Clone>(v: &[T], start: i64, end: i64) -> Vec<T> {
    let (s, e) = slice_bounds(start, end, v.len());
    if s >= e { Vec::new() } else { v[s..e].to_vec() }
}

/// `slice` of a list nothing else holds: cut where it lies, its items
/// moved, never copied (`lines[path]` drops the empty piece after the last
/// break of its millions so).
pub fn slice_taken<T>(mut v: Vec<T>, start: i64, end: i64) -> Vec<T> {
    let (s, e) = slice_bounds(start, end, v.len());
    if s >= e {
        return Vec::new();
    }
    v.truncate(e);
    v.drain(..s);
    v
}

/// How many items a collection builtin walks in a tensor: a vector's
/// numbers, a matrix's rows (spec, Collections — what `len` counts and an
/// index reads).
fn items_of(t: &crate::tensor::CrowTensor) -> usize {
    t.shape().first().copied().unwrap_or(0)
}

/// `slice[tensor, start, end]`: its items from `start` to `end` — a
/// vector's numbers, a matrix's rows — their positions as the array form's
/// (`slice_bounds`), counted in items; an empty slice keeps the rest of
/// the shape (a matrix of no rows). (The positions had been counted in
/// numbers: `slice[m, -1, 3]` of three rows was empty, and `slice[m, 0,
/// 5]` stopped.)
pub fn slice_tensor(t: &crate::tensor::CrowTensor, start: i64, end: i64) -> crate::tensor::CrowTensor {
    let (s, e) = slice_bounds(start, end, items_of(t));
    if t.ndim() == 0 {
        return crate::tensor::CrowTensor::from_vec(vec![], vec![0]);
    }
    t.slice(0, s, e.max(s))
}

/// `slice[text, start, end]` counts characters, so a slice never lands
/// inside a glyph and both modes agree on `'héllo'`.
pub fn slice_str(s: &str, start: i64, end: i64) -> String {
    crate::text::slice_known(s, &crate::text::Known::new(), start, end)
}

/// `sort[arr]` with the caller's ordering (the interpreter orders its
/// dynamic values; the typed sorts below are for the compiled program).
pub fn sort_by<T, F: FnMut(&T, &T) -> std::cmp::Ordering>(mut v: Vec<T>, cmp: F) -> Vec<T> {
    v.sort_by(cmp);
    v
}

pub fn sort_ints(mut v: Vec<i64>) -> Vec<i64> {
    v.sort_unstable();
    v
}

/// The order `sort` puts numbers in, in both modes: ascending, NaN last.
/// (NaN compared equal to everything, so a list holding one sorted to an
/// order that depended on where it stood.)
pub fn order_floats(a: &f64, b: &f64) -> std::cmp::Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
    }
}

pub fn sort_floats(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(order_floats);
    v
}

/// `sort[t]` of a vector: its numbers in order. (Compiled, a NaN among
/// them panicked.) A matrix's items are its rows, which have no order, as
/// lists have none (spec, Collections): refused before the program runs
/// where its rank is known, and here where it shows only as it runs.
pub fn sort_tensor(t: &crate::tensor::CrowTensor) -> Result<crate::tensor::CrowTensor, String> {
    if t.ndim() >= 2 {
        return Err(SORT_ROWS.to_string());
    }
    let v = sort_floats(t.to_vec());
    let n = v.len();
    Ok(crate::tensor::CrowTensor::from_vec(v, vec![n]))
}

/// The words `sort` of a matrix is refused with, in both modes.
pub const SORT_ROWS: &str = "sort[] orders numbers or text, and a matrix's items are its rows, which have no order: sort[flatten[m]] orders its numbers";

pub fn sort_strs(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// `set[map, key, value]`: the map with the entry added or replaced.
pub fn map_set<K: Ord, T>(mut m: BTreeMap<K, T>, key: K, value: T) -> BTreeMap<K, T> {
    m.insert(key, value);
    m
}

/// `del[map, key]`: the map without the entry, unchanged if absent.
pub fn map_del<K: Ord, T>(mut m: BTreeMap<K, T>, key: &K) -> BTreeMap<K, T> {
    m.remove(key);
    m
}

// ── the collections a program calls ─────────────────────────────────
// One function each, generic over the items: the compiled program calls
// it with its typed items, the interpreter with its own values, so a list
// means one thing to both (docs/bug-classes.md §4).

/// `set[map, key, value]`.
pub fn set<K: Ord + Clone, T>(mut m: BTreeMap<K, T>, key: &K, value: T) -> BTreeMap<K, T> {
    set_in(&mut m, key, value);
    m
}

/// `set[m, k, v]` where the map lies (the interpreter's map, written in
/// place when nothing else holds it).
pub fn set_in<K: Ord + Clone, T>(m: &mut BTreeMap<K, T>, key: &K, value: T) {
    // (an entry the map holds takes the value where it lies: the key had
    // been copied for every update, a string made per count)
    match m.get_mut(key) {
        Some(slot) => *slot = value,
        None => {
            m.insert(key.clone(), value);
        }
    }
}

/// `len[list]`.
pub fn len<T>(v: &[T]) -> i64 {
    v.len() as i64
}

/// `len[text]`, in characters.
pub fn len_text(s: &str) -> i64 {
    crate::text::len_known(s, &crate::text::Known::new())
}

/// `len[map]`: its entries.
pub fn len_map<K, T>(m: &BTreeMap<K, T>) -> i64 {
    m.len() as i64
}

/// `len[tensor]`: the items a loop walks and an index reads — a vector's
/// numbers, a matrix's rows (its first dimension). (It had counted every
/// number, so `for i in range[len[m]]` read past a matrix's last row.)
pub fn len_tensor(t: &crate::tensor::CrowTensor) -> i64 {
    match t.shape() {
        [rows, _, ..] => *rows as i64,
        _ => t.len() as i64,
    }
}

/// What a loop over a matrix walks: its rows. A tensor's rank is in its
/// type (spec, Arrays), and the lowering decides from it whether a loop
/// walks rows or numbers and an index reads a row or a number — refusing
/// the decision where the rank is not known — so both backends read a
/// value through these four, and a value whose rank disagrees with its
/// type stops them with the same words: a bug in Crow's shape rules, never
/// a silent difference between the two.
pub fn walk_rows(t: &crate::tensor::CrowTensor) -> Result<Vec<crate::tensor::CrowTensor>, String> {
    if t.ndim() < 2 {
        return Err(rank_disagrees("rows", "a matrix", t));
    }
    Ok(t.rows())
}

/// What a loop over a vector walks: its numbers.
pub fn walk_numbers(t: &crate::tensor::CrowTensor) -> Result<Vec<f64>, String> {
    if t.ndim() >= 2 {
        return Err(rank_disagrees("numbers", "a vector", t));
    }
    Ok(t.to_vec())
}

/// `m[i]` of a matrix: its row, or the reason the index is outside.
pub fn row_at(t: &crate::tensor::CrowTensor, i: i64) -> Result<crate::tensor::CrowTensor, String> {
    if t.ndim() < 2 {
        return Err(rank_disagrees("a row", "a matrix", t));
    }
    Ok(t.index0(crate::stops::row(i, t.shape()[0])?))
}

/// `v[i]` of a vector: its number, or the reason the index is outside.
#[inline]
pub fn number_at(t: &crate::tensor::CrowTensor, i: i64) -> Result<f64, String> {
    if let Some(v) = t.number_fast(i) {
        return Ok(v);
    }
    if t.ndim() >= 2 {
        return Err(rank_disagrees("a number", "a vector", t));
    }
    Ok(t.get_flat(crate::stops::item(i, t.len())?))
}

/// `t[i] = x` of a tensor: the number at flat index `i` (counted from the
/// end when negative, refused past it in the words a list's index uses)
/// written in place — in both modes, which had each copied the tensor out,
/// set one number and built it again, at every write.
#[inline]
pub fn set_flat_at(t: &mut crate::tensor::CrowTensor, i: i64, x: f64) -> Result<(), String> {
    // (one position of a matrix is its row, which a number is not: the
    // write had landed on the flat number `i` while `m[i]` read the row)
    if t.ndim() >= 2 {
        return Err(at_positions(t.ndim(), 1));
    }
    if t.set_fast(i, x) {
        return Ok(());
    }
    let k = crate::stops::item(i, t.len())?;
    t.set_flat(k, x);
    Ok(())
}

/// The words a write at the wrong count of positions stops with: a number of
/// a tensor is written at one position per axis.
pub fn at_positions(axes: usize, given: usize) -> String {
    format!(
        "a tensor of {} {} takes a number at {} {}, one per axis, and was given {} — `m[i][j] = x` writes a matrix's number, and `m[i] = row` a row of its own length",
        axes,
        if axes == 1 { "axis" } else { "axes" },
        axes,
        if axes == 1 { "position" } else { "positions" },
        given
    )
}

/// `m[i][j] = x`: the number at one position per axis (each counted from
/// the end when negative, refused past it in the words a list's index
/// uses) written where the tensor lies. Both modes had failed on a chained
/// index — the interpreter as it ran, the compiled program not built.
pub fn set_at_in_place(t: &mut crate::tensor::CrowTensor, at: &[i64], x: f64) -> Result<(), String> {
    let shape: Vec<usize> = t.shape().to_vec();
    if at.len() != shape.len() {
        return Err(at_positions(shape.len(), at.len()));
    }
    let mut flat = 0usize;
    for (&i, &n) in at.iter().zip(&shape) {
        flat = flat * n + crate::stops::item(i, n)?;
    }
    t.set_flat(flat, x);
    Ok(())
}

/// What a part of a tensor holds, in words: a number, `n numbers`, a shape.
fn held(shape: &[usize]) -> String {
    match shape {
        [] => "a number".to_string(),
        [n] => format!("{} {}", n, if *n == 1 { "number" } else { "numbers" }),
        _ => format!("shape {:?}", shape),
    }
}

/// The words a part written of another shape stops with.
pub fn part_disagrees(rest: &[usize], given: &[usize]) -> String {
    let what = if rest.len() == 1 { "a row" } else if rest.is_empty() { "a number's place" } else { "a part" };
    format!("{} here holds {}, and the value written holds {} — a part is written as one of its own shape", what, held(rest), held(given))
}

/// `m[i] = row` (fewer positions than the tensor has axes): the part there —
/// a matrix's row — replaced, where the tensor lies, by a tensor of exactly
/// its shape; each position counted from the end when negative, refused
/// past it in the words a list's index uses. (A row had been refused:
/// "build the matrix anew".)
pub fn set_part_in_place(t: &mut crate::tensor::CrowTensor, at: &[i64], part: &crate::tensor::CrowTensor) -> Result<(), String> {
    let shape: Vec<usize> = t.shape().to_vec();
    if at.is_empty() || at.len() > shape.len() {
        return Err(at_positions(shape.len(), at.len()));
    }
    let rest = &shape[at.len()..];
    if part.shape() != rest {
        return Err(part_disagrees(rest, part.shape()));
    }
    let mut start = 0usize;
    for (&i, &n) in at.iter().zip(&shape) {
        start = start * n + crate::stops::item(i, n)?;
    }
    let size: usize = rest.iter().product();
    for (k, v) in part.to_vec().into_iter().enumerate() {
        t.set_flat(start * size + k, v);
    }
    Ok(())
}

/// `m[i] = row`'s row: the tensor with that part written.
pub fn set_part(t: &crate::tensor::CrowTensor, at: Vec<i64>, part: &crate::tensor::CrowTensor) -> Result<crate::tensor::CrowTensor, String> {
    let mut t = t.clone();
    set_part_in_place(&mut t, &at, part)?;
    Ok(t)
}

/// `set_part` given the tensor (`m = __set_part[m, [i], row]`): written
/// where it lies when nothing else holds it.
pub fn set_part_taken(mut t: crate::tensor::CrowTensor, at: Vec<i64>, part: &crate::tensor::CrowTensor) -> Result<crate::tensor::CrowTensor, String> {
    set_part_in_place(&mut t, &at, part)?;
    Ok(t)
}

/// `m[i][j] = x`'s row: the tensor with that number written.
pub fn set_at(t: &crate::tensor::CrowTensor, at: Vec<i64>, x: f64) -> Result<crate::tensor::CrowTensor, String> {
    let mut t = t.clone();
    set_at_in_place(&mut t, &at, x)?;
    Ok(t)
}

/// `set_at` given the tensor (`m = __set_at[m, …]`, as the lowering writes
/// `m[i][j] = x`): written where it lies when nothing else holds it.
pub fn set_at_taken(mut t: crate::tensor::CrowTensor, at: Vec<i64>, x: f64) -> Result<crate::tensor::CrowTensor, String> {
    set_at_in_place(&mut t, &at, x)?;
    Ok(t)
}

/// A tensor whose rank nothing states, handed where a function's copies
/// hold tensors of the ranks `ranks` names, a bit per rank (spec,
/// Specialization; Design Note "rank is in the type"): the tensor where its
/// rank is one of them, and where it is not, a stop naming the function, in
/// both modes — a copy reads what it is handed by the rank its type says.
pub fn of_rank(t: &crate::tensor::CrowTensor, ranks: i64, who: &str) -> Result<crate::tensor::CrowTensor, String> {
    let has = t.shape().len();
    if has < 63 && ranks & (1i64 << has) != 0 {
        return Ok(t.clone());
    }
    let held: Vec<usize> = (0..63usize).filter(|r| ranks & (1i64 << r) != 0).collect();
    let axes = |n: usize| if n == 1 { "axis" } else { "axes" };
    let listed = match held.as_slice() {
        [one] => format!("{} {}", one, axes(*one)),
        [rest @ .., last] => format!("{} or {} axes", rest.iter().map(|r| r.to_string()).collect::<Vec<_>>().join(", "), last),
        [] => "no rank".to_string(),
    };
    let whose = if held.len() == 1 { "as another call hands it" } else { "as other calls hand them" };
    Err(format!(
        "`{}` holds a tensor of {} there, {}, and this one has {} {}: one copy of a function holds one rank — state this tensor's where it is made (`reshape[t, …]` with its sizes, `flatten[t]` for a vector)",
        who,
        listed,
        whose,
        has,
        axes(has)
    ))
}

/// Whether a tensor has `rank` axes: the copy of a function a tensor whose
/// rank nothing states is handed to, chosen as the program runs.
pub fn has_rank(t: &crate::tensor::CrowTensor, rank: i64) -> bool {
    i64::try_from(t.shape().len()).is_ok_and(|h| h == rank)
}

/// A vector of no numbers.
pub fn no_numbers() -> crate::tensor::CrowTensor {
    crate::tensor::CrowTensor::default()
}

fn rank_disagrees(read: &str, typed: &str, t: &crate::tensor::CrowTensor) -> String {
    format!(
        "the program reads {} of a tensor its type says is {}, but the value has shape {:?} — a bug in Crow's shape rules, not in this program",
        read,
        typed,
        t.shape()
    )
}

/// `len[frame]`: its rows.
pub fn len_frame(f: &crate::frame::CrowFrame) -> i64 {
    f.nrows() as i64
}

/// `len[col]`: a frame's column's cells, a missing one too.
pub fn len_column(c: &crate::frame::CrowColumn) -> i64 {
    c.len() as i64
}

/// `len[j]` of a parsed JSON value: a list's items, an object's entries,
/// text's characters. A number or a bool has no length: the refusal the
/// interpreter gives the value it parsed to (the table's words for `len`).
pub fn len_json(j: &serde_json::Value) -> Result<i64, String> {
    let got = match j {
        _ if crate::json::not_finite(j).is_some() => "a number",
        serde_json::Value::Array(_) | serde_json::Value::Object(_) | serde_json::Value::String(_) => return Ok(crate::json::len(j)),
        serde_json::Value::Number(n) if n.is_i64() || n.is_u64() => "an int",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::Bool(_) => "a bool",
        serde_json::Value::Null => "a value",
    };
    Err(format!("len[] takes a list, text, a map, numbers, a frame or bytes, got {}", got))
}

/// `x in list`: whether an item is `x`, compared as `eq` compares
/// (a record field by field, a map entry by entry).
/// The items where the mask is true: `xs[mask]` (spec, Arrays). A mask of
/// another length than the list stops.
pub fn pick_items<T: Clone>(v: &[T], mask: &[bool]) -> Result<Vec<T>, String> {
    if mask.len() != v.len() {
        return Err(format!("a mask of {} picks from a list of {}: they must be as long as each other", mask.len(), v.len()));
    }
    Ok(v.iter().zip(mask).filter(|(_, m)| **m).map(|(x, _)| x.clone()).collect())
}

/// A map from a list of keys and a list of values, in order: `map[keys,
/// values]` (spec, Maps). Lists of different lengths, or a key that
/// repeats, stop.
pub fn map_of<K: Ord + Clone + std::fmt::Display, T: Clone>(keys: &[K], values: &[T]) -> Result<BTreeMap<K, T>, String> {
    if keys.len() != values.len() {
        return Err(format!("map[keys, values] takes lists as long as each other, got {} keys and {} values", keys.len(), values.len()));
    }
    let mut m = BTreeMap::new();
    for (k, v) in keys.iter().zip(values) {
        if m.insert(k.clone(), v.clone()).is_some() {
            return Err(format!("map[keys, values]: the key '{}' repeats", k));
        }
    }
    Ok(m)
}


pub fn contains<T: PartialEq>(v: &[T], x: &T) -> bool {
    v.contains(x)
}

/// `part in text`.
pub fn contains_text(s: &str, part: &str) -> bool {
    s.contains(part)
}

/// `x in tensor` of a vector: whether one of its numbers is `x`. A
/// matrix's items are its rows, and a number is none of them: refused
/// before the program runs where the rank is known, and here where it
/// shows only as it runs (it had asked the matrix's numbers).
pub fn contains_number(t: &crate::tensor::CrowTensor, x: f64) -> Result<bool, String> {
    if t.ndim() >= 2 {
        return Err(NUMBER_IN_ROWS.to_string());
    }
    Ok(t.numbers().contains(&x))
}

/// The words `x in m` of a number and a matrix is refused with.
pub const NUMBER_IN_ROWS: &str = "`x in m` asks whether an item of m is x, and a matrix's items are its rows, which a number is not: `x in flatten[m]` asks its numbers";

/// `keys[map]`, in order.
pub fn keys<K: Clone, T>(m: &BTreeMap<K, T>) -> Vec<K> {
    m.keys().cloned().collect()
}

/// `values[map]`, in their keys' order.
pub fn values<K, T: Clone>(m: &BTreeMap<K, T>) -> Vec<T> {
    m.values().cloned().collect()
}

/// `key in map`.
pub fn has<K: Ord, T>(m: &BTreeMap<K, T>, key: &K) -> bool {
    m.contains_key(key)
}

/// `reverse[text]`, by character: ASCII text by its bytes.
pub fn reverse_text(s: &str) -> String {
    if s.is_ascii() {
        let mut b = s.as_bytes().to_vec();
        b.reverse();
        return String::from_utf8(b).unwrap_or_else(|_| s.chars().rev().collect());
    }
    s.chars().rev().collect()
}

/// `reverse` of a text nothing else holds: ASCII text reversed where it
/// lies, any other by character.
pub fn reverse_text_taken(s: String) -> String {
    if s.is_ascii() {
        let mut b = s.into_bytes();
        b.reverse();
        return String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).chars().rev().collect());
    }
    s.chars().rev().collect()
}

/// `reverse[tensor]`: its items backwards — a vector's numbers, a matrix's
/// rows — the shape kept. (It had answered the numbers backwards as one
/// axis, which a matrix's type did not say.)
pub fn reverse_tensor(t: &crate::tensor::CrowTensor) -> crate::tensor::CrowTensor {
    let rows = items_of(t);
    let v = t.to_vec();
    if t.ndim() == 0 || rows == 0 || v.is_empty() {
        return crate::tensor::CrowTensor::from_vec(v, t.shape().to_vec());
    }
    let width = v.len() / rows;
    let out: Vec<f64> = v.chunks_exact(width).rev().flatten().copied().collect();
    crate::tensor::CrowTensor::from_vec(out, t.shape().to_vec())
}

/// `pop[tensor]`: all its items but the last — a vector's numbers, a
/// matrix's rows — the rest of the shape kept; an empty tensor stays empty.
/// (It had dropped the last number and answered one axis.)
pub fn pop_tensor(t: &crate::tensor::CrowTensor) -> crate::tensor::CrowTensor {
    let rows = items_of(t);
    if t.ndim() == 0 || rows == 0 {
        return t.clone();
    }
    t.slice(0, 0, rows - 1)
}

/// A vector of whole numbers as a compiled function keeps it (`Vec<i64>`,
/// emit_rs/vectors.rs): each number as a tensor holds it.
pub fn ints_of(t: &crate::tensor::CrowTensor) -> Vec<i64> {
    t.numbers().iter().map(|x| *x as i64).collect()
}

/// A vector of whole numbers made back into the tensor it stands for.
pub fn tensor_of_ints(v: &[i64]) -> crate::tensor::CrowTensor {
    crate::tensor::CrowTensor::from_vec(v.iter().map(|n| *n as f64).collect(), vec![v.len()])
}

/// A computed whole number written into a vector of whole numbers, which
/// holds its numbers as floats: exact to 2^53, stopped past it (Vijay,
/// 2026-10-29: it had rounded silently — `[a, 3]` with `a = 2 ^ 60 + 1`
/// held 2^60, and `xs[0] eq a` was false in both modes).
pub fn whole_in_vector(n: i64) -> Result<f64, String> {
    if n.unsigned_abs() <= 1 << 53 { Ok(n as f64) } else { Err(past_vector(n)) }
}

/// The stop's words, both modes'.
pub fn past_vector(n: impl std::fmt::Display) -> String {
    format!("{} is past 2^53, and a list of whole numbers written down is a vector, which holds its numbers as floats — grow the list with push, a list of ints, to keep every digit", n)
}

/// A whole number as a tensor holds it: itself up to 2^53, past that the
/// float nearest it, so a vector of ints kept as ints holds what the
/// tensor would, in both modes. (Through the float every time, the round
/// trip had cost a brainfuck interpreter a third of its time.)
#[inline(always)]
pub fn held_int(n: i64) -> i64 {
    if n.unsigned_abs() <= 1 << 53 { n } else { held_far(n) }
}

#[cold]
fn held_far(n: i64) -> i64 {
    n as f64 as i64
}

/// `push[tensor, x]`: a number onto a vector.
pub fn push_number(t: &crate::tensor::CrowTensor, x: f64) -> Result<crate::tensor::CrowTensor, String> {
    t.push_scalar(x)
}

/// `push[t, x]` given the tensor (`x = push[x, n]`): appended where it
/// lies when nothing else holds it (`CrowTensor::push_scalar_in_place`).
pub fn push_number_taken(mut t: crate::tensor::CrowTensor, x: f64) -> Result<crate::tensor::CrowTensor, String> {
    t.push_scalar_in_place(x)?;
    Ok(t)
}

/// An int where a record or none is held — a field only ever given 0,
/// handed to a function that takes a record or none: 0 is none, and
/// another int is no record (the compiled program holds none there, never
/// an int).
pub fn none_of(n: i64) -> Result<i64, String> {
    if n == 0 {
        Ok(0)
    } else {
        Err(format!("a record or 0 (none) is needed here, and this value is {}", n))
    }
}

/// `push[matrix, row]`: a row onto a matrix.
pub fn push_row(t: &crate::tensor::CrowTensor, row: &crate::tensor::CrowTensor) -> Result<crate::tensor::CrowTensor, String> {
    t.push_row(row)
}

/// `concat[a, b]` of text.
pub fn concat_text(a: &str, b: &str) -> String {
    format!("{}{}", a, b)
}

/// `concat[a, b]` of tensors, along the first axis.
pub fn concat_tensors(a: &crate::tensor::CrowTensor, b: &crate::tensor::CrowTensor) -> Result<crate::tensor::CrowTensor, String> {
    a.try_concat(b, 0)
}

/// `concat[a, b, axis]` of tensors.
pub fn concat_axis(a: &crate::tensor::CrowTensor, b: &crate::tensor::CrowTensor, axis: i64) -> Result<crate::tensor::CrowTensor, String> {
    a.try_concat(b, axis)
}

/// `range[n]`: 0 up to `n`.
pub fn range_to(n: i64) -> Result<Vec<i64>, String> {
    range(0, n, 1)
}

/// `range[start, stop]`.
pub fn range_from(start: i64, stop: i64) -> Result<Vec<i64>, String> {
    range(start, stop, 1)
}

/// `map[]`: an empty map, its values' type what the program puts in it.
pub fn map_new<K, T>() -> BTreeMap<K, T> {
    BTreeMap::new()
}

// ── a plain number's math ───────────────────────────────────────────
// (on the dual numbers a function `grad` differentiates, each is the
// derivative's own form, written with the program)

/// `abs[n]` of an int; past 64 bits, the reason.
pub fn abs_int(n: i64) -> Result<i64, String> {
    crate::stops::abs(n)
}

/// `abs[x]` of a float.
pub fn abs_float(x: f64) -> f64 {
    x.abs()
}

/// `sqrt[x]`: NaN of a negative number, as the float's is.
pub fn sqrt(x: f64) -> f64 {
    x.sqrt()
}

/// `floor`, `ceil` and `round` of an int: the int.
pub fn whole(n: i64) -> i64 {
    n
}

/// `floor[x]`: the int at or below, cut to 64 bits (NaN is 0).
pub fn floor(x: f64) -> i64 {
    x.floor() as i64
}

/// `ceil[x]`: the int at or above, cut to 64 bits (NaN is 0).
pub fn ceil(x: f64) -> i64 {
    x.ceil() as i64
}

/// `round[x]`: the nearest int, a half away from zero, cut to 64 bits.
pub fn round(x: f64) -> i64 {
    x.round() as i64
}

// ── the program and its system ──────────────────────────────────────

/// The arguments of a program crow runs from its source, handed by crow's
/// own command (`hand_args`). Unset, the process is the program's compiled
/// binary, and its arguments are its own.
static HANDED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Crow hands the arguments of the program it runs: the words after the
/// source file of its command. The process had been taken for crow when
/// its binary was named `crow`, so a crow under another name answered its
/// own arguments too (`['run', '-i', 'main.co', '1']` interpreted, `['1']`
/// compiled), and a compiled program named `crow` lost its arguments.
pub fn hand_args(args: Vec<String>) {
    let _ = HANDED.set(args);
}

/// `args[]`: the arguments the program was given — after the source file
/// when `crow` runs it, after the program when it runs compiled.
pub fn args() -> Vec<String> {
    match HANDED.get() {
        Some(handed) => handed.clone(),
        None => std::env::args().skip(1).collect(),
    }
}

/// `env[name]`: the variable's text, or its absence as the reason.
pub fn env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("environment variable '{}' not set", name))
}

/// `env[name, default]`: the variable's text, or the default as text — a
/// variable is text whichever answers (the interpreter had answered a
/// default of another type as that type). It never fails: its row says so,
/// or a function answering it answered a value that can fail, and a frame's
/// column made of it was refused (Myna's workspace folder, 2026-11-06).
pub fn env_or(name: &str, default: &crate::cell::Cell) -> String {
    std::env::var(name).unwrap_or_else(|_| default.text())
}

/// `input[]`: a line from stdin.
pub fn input() -> Result<String, String> {
    read_line(None)
}

/// `input[prompt]`: the prompt, then a line from stdin.
pub fn input_prompt(prompt: &str) -> Result<String, String> {
    read_line(Some(prompt))
}

/// `exit[]`: the program ends, what it printed written out.
pub fn exit() {
    exit_code(0)
}

/// `exit[code]`: the program ends with the code.
pub fn exit_code(code: i64) {
    use std::io::Write;
    crate::display::flush_output();
    let _ = std::io::stdout().flush();
    std::process::exit(code as i32)
}

/// `sleep[ms]` of an int: milliseconds; one that is negative is refused.
pub fn sleep_ms(ms: i64) -> Result<(), String> {
    if ms < 0 {
        return Err(format!("sleep[] takes a time that is not negative (got {})", ms));
    }
    // (what was logged, written before the program waits)
    crate::display::flush_output();
    std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    Ok(())
}

/// `halt[reason]`: the program stops with the reason, on the line of the
/// call, as a builtin given what it cannot take does — a program's own
/// precondition, and a standard module's written in Crow (spec, When a
/// Program Stops). (Named `halt`, as `assert`'s own words have it: `stop`
/// is a trading program's stop-loss, a bus's stop.)
pub fn halt(reason: &str) -> Result<(), String> {
    Err(reason.to_string())
}

/// What stands where a program reads an item of a list it never gives
/// one (spec, Lists: a list never given an item): no run reaches it — a
/// loop over such a list runs no rounds, and an index into it stops
/// first, past the list's end. Reached, a list typed as never holding an
/// item held one: a bug in Crow.
pub fn unreached() -> Result<(), String> {
    Err("a list this program never gives an item held one here: a bug in Crow, not in this program".to_string())
}

/// `sleep[s]` of a float: seconds; one that is negative is refused.
pub fn sleep_secs(s: f64) -> Result<(), String> {
    if s.is_nan() || s < 0.0 || s.is_infinite() {
        return Err(format!("sleep[] takes a time that is not negative (got {})", s));
    }
    // (one longer than there is a clock for had stopped in Rust's words)
    let long = std::time::Duration::try_from_secs_f64(s).map_err(|_| format!("sleep[] takes fewer seconds than 2 ^ 64 (got {})", s))?;
    crate::display::flush_output();
    std::thread::sleep(long);
    Ok(())
}


/// `rand[]`: a float in [0, 1) from the program's RNG, the one `seed[n]`
/// seeds, so a seeded program draws the same numbers in both modes.
pub fn rand_float() -> f64 {
    let mut out = 0.0;
    crate::rng::with_rng(|r| out = r.random::<f64>());
    out
}

/// `rand[n]`: an int in 0..n; `n` must be positive.
pub fn rand_int(n: i64) -> Result<i64, String> {
    if n <= 0 {
        return Err(format!("rand[n] needs a positive n, got {}", n));
    }
    let mut out = 0;
    crate::rng::with_rng(|r| out = r.random_range(0..n));
    Ok(out)
}

/// `rand[min, max]`: an int in min..=max; `max` must not be below `min`.
pub fn rand_between(min: i64, max: i64) -> Result<i64, String> {
    if max < min {
        return Err(format!("rand[min, max] needs min <= max, got {} and {}", min, max));
    }
    let mut out = 0;
    crate::rng::with_rng(|r| out = r.random_range(min..=max));
    Ok(out)
}

/// `join[tensor, sep]`: a whole number prints without a decimal point,
/// as it does in a list, everything else as the number is.
/// `min[a, b]` of two ints.
pub fn min_ints(a: i64, b: i64) -> i64 {
    a.min(b)
}

/// `max[a, b]` of two ints.
pub fn max_ints(a: i64, b: i64) -> i64 {
    a.max(b)
}

/// `min[a, b]` of numbers (an int beside a float is a float): NaN where
/// either is, as `min[t]` of a tensor holding one answers (the other had
/// been the answer, as f64's `min` gives it).
pub fn min_floats(a: f64, b: f64) -> f64 {
    crate::tensor::nan_min(a, b)
}

/// `max[a, b]` of numbers: NaN where either is.
pub fn max_floats(a: f64, b: f64) -> f64 {
    crate::tensor::nan_max(a, b)
}

/// `join[items, sep]`: the items' words (`crate::cell::Words`) between
/// separators.
pub fn join_words(items: &[String], sep: &str) -> String {
    items.join(sep)
}

pub fn join_floats(v: &[f64], sep: &str) -> String {
    v.iter()
        .map(|&x| crate::display::whole(x).map_or_else(|| x.to_string(), |n| n.to_string()))
        .collect::<Vec<String>>()
        .join(sep)
}

/// What `shell[cmd]` answers: the exit status and what the command wrote,
/// trailing whitespace trimmed from both streams. It is the compiled
/// program's `CrowShell`, shown as the interpreter shows its record.
#[derive(Debug, Clone, PartialEq)]
pub struct Shell {
    pub status: i64,
    pub stdout: String,
    pub stderr: String,
}

impl Shell {
    /// The record a failed call holds — a command that never ran — as a
    /// compiled program's own structs have theirs (`crow_default`).
    pub fn crow_default() -> Self {
        Shell { status: -1, stdout: String::new(), stderr: String::new() }
    }
}

impl crate::display::CrowDisplay for Shell {
    fn crow_repr(&self) -> String {
        format!("[status = {}, stderr = {}, stdout = {}]", self.status.crow_repr(), self.stderr.crow_repr(), self.stdout.crow_repr())
    }
}

/// A command's answer as JSON: the object the interpreter's record encodes
/// as.
impl crate::json::ToJson for Shell {
    fn to_json(&self) -> serde_json::Value {
        crate::json::object(vec![("status", self.status.to_json()), ("stderr", self.stderr.to_json()), ("stdout", self.stdout.to_json())])
    }
}

/// `shell[cmd]` through `sh -c`. Only a command that cannot start is an
/// error; a non-zero exit is an answer, read from `.status`.
pub fn shell(cmd: &str) -> Result<Shell, String> {
    match std::process::Command::new("sh").arg("-c").arg(cmd).output() {
        Ok(out) => Ok(Shell {
            status: out.status.code().unwrap_or(-1) as i64,
            stdout: String::from_utf8_lossy(&out.stdout).trim_end().to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).trim_end().to_string(),
        }),
        Err(e) => Err(format!("shell failed: {}", e)),
    }
}

/// `input[]` / `input[prompt]`: one line from stdin without its line
/// ending and nothing else removed; the prompt is written first.
pub fn read_line(prompt: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    // (what was logged first, then the prompt)
    crate::display::flush_output();
    if let Some(p) = prompt {
        print!("{}", p);
        let _ = std::io::stdout().flush();
    }
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        // (the end of the input is no line: a failure the program can see,
        // as Python's EOFError is — an empty text there had been a blank
        // line forever, and a loop reading every line never ended; Rosetta
        // Code, ABC correlation)
        Ok(0) => Err("end of input".to_string()),
        Ok(_) => Ok(without_ending(&line).to_string()),
        Err(e) => Err(format!("input error: {}", e)),
    }
}

/// A line without the ending it was written with, `\n` or `\r\n`, and
/// nothing else (every `\r` before it had gone too).
fn without_ending(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_line_loses_its_ending_and_nothing_else() {
        for (line, text) in [("one\n", "one"), ("one\r\n", "one"), ("one\r\r\n", "one\r"), ("one ", "one "), ("\n", ""), ("one\t\n", "one\t")] {
            assert_eq!(super::without_ending(line), text, "{:?}", line);
        }
    }

    #[test]
    fn a_sleep_past_the_clock_is_refused_in_crows_words() {
        assert_eq!(super::sleep_secs(1e300).unwrap_err(), format!("sleep[] takes fewer seconds than 2 ^ 64 (got {})", 1e300));
        assert!(super::sleep_secs(f64::NAN).is_err() && super::sleep_secs(-1.0).is_err());
    }

    /// The line standing where a program reads an item of a list it never
    /// gives one is never reached; a run that reached it stops, saying the
    /// bug is Crow's (no program can reach it, so no suite runs it).
    #[test]
    fn the_unreached_line_stops_naming_a_bug_in_crow() {
        let why = super::unreached().unwrap_err();
        assert!(why.contains("a bug in Crow, not in this program"), "{why}");
    }

    /// A number of a tensor is written at one position per axis, each
    /// counted from the end when negative; one position of a matrix is its
    /// row, which a number is not.
    #[test]
    fn a_number_is_written_at_one_position_per_axis() {
        let mut m = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        set_at_in_place(&mut m, &[0, 1], 9.0).unwrap();
        set_at_in_place(&mut m, &[-1, -1], 0.5).unwrap();
        assert_eq!(m.to_vec(), vec![1.0, 9.0, 3.0, 0.5]);
        assert!(set_at_in_place(&mut m, &[2, 0], 1.0).unwrap_err().contains("out of range"));
        assert!(set_at_in_place(&mut m, &[0], 1.0).unwrap_err().contains("takes a number at 2 positions"));
        assert!(set_flat_at(&mut m, 0, 1.0).unwrap_err().contains("takes a number at 2 positions"));
        let mut v = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0], vec![2]);
        set_flat_at(&mut v, 1, 7.0).unwrap();
        assert_eq!(v.to_vec(), vec![1.0, 7.0]);
        // a row of a matrix is written as one of its own length
        let row = crate::tensor::CrowTensor::from_vec(vec![7.0, 8.0], vec![2]);
        set_part_in_place(&mut m, &[-1], &row).unwrap();
        assert_eq!(m.to_vec(), vec![1.0, 9.0, 7.0, 8.0]);
        let long = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        assert_eq!(set_part_in_place(&mut m, &[0], &long).unwrap_err(), "a row here holds 2 numbers, and the value written holds 3 numbers — a part is written as one of its own shape");
        assert!(set_part_in_place(&mut v, &[0], &row).unwrap_err().contains("a number's place here holds a number"));
        // a part of a tensor of three axes: a matrix at one position
        let mut cube = crate::tensor::CrowTensor::from_vec(vec![0.0; 8], vec![2, 2, 2]);
        let plane = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        set_part_in_place(&mut cube, &[1], &plane).unwrap();
        set_part_in_place(&mut cube, &[0, 1], &row).unwrap();
        assert_eq!(cube.to_vec(), vec![0.0, 0.0, 7.0, 8.0, 1.0, 2.0, 3.0, 4.0]);
    }

    /// A slice's positions count from the end when negative, then clamp —
    /// lists, tensors and text alike (a negative end had been 0).
    #[test]
    fn a_slice_counts_from_the_end_when_negative() {
        let xs = vec![1, 2, 3, 4];
        assert_eq!(slice(&xs, 0, -1), vec![1, 2, 3]);
        assert_eq!(slice(&xs, -2, 4), vec![3, 4]);
        assert_eq!(slice(&xs, -10, 2), vec![1, 2]);
        assert_eq!(slice(&xs, 1, -10), Vec::<i32>::new());
        assert_eq!(slice(&xs, 1, 10), vec![2, 3, 4]);
        assert_eq!(slice_taken(xs.clone(), -3, -1), vec![2, 3]);
        let t = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        assert_eq!(slice_tensor(&t, 0, -1).len(), 2);
        assert_eq!(slice_str("abcd", 0, -1), "abc");
        assert_eq!(slice_str("héllo", -3, 5), "llo");
        assert_eq!(slice_str("héllo", 0, -4), "h");
        assert!(crate::text::slice_is("héllo", &crate::text::Known::new(), 1, -2, "él"));
        assert_eq!(slice_str("", 0, -1), "");
    }

    use super::*;

    #[test]
    fn range_walks_up_and_down_and_refuses_zero() {
        assert_eq!(range(0, 5, 1).unwrap(), vec![0, 1, 2, 3, 4]);
        assert_eq!(range(2, 8, 3).unwrap(), vec![2, 5]);
        assert_eq!(range(5, 0, -2).unwrap(), vec![5, 3, 1]);
        assert_eq!(range(3, 3, 1).unwrap(), Vec::<i64>::new());
        assert!(range(0, 1, 0).is_err());
        // near the last int the range ends instead of wrapping round forever
        assert_eq!(range(i64::MAX - 6, i64::MAX, 5).unwrap(), vec![i64::MAX - 6, i64::MAX - 1]);
        assert_eq!(range(i64::MIN + 6, i64::MIN, -5).unwrap(), vec![i64::MIN + 6, i64::MIN + 1]);
    }

    #[test]
    fn slice_clamps_and_never_panics() {
        let v = vec![10, 20, 30, 40, 50];
        assert_eq!(slice(&v, 1, 3), vec![20, 30]);
        assert_eq!(slice(&v, 3, 99), vec![40, 50]);
        // a negative position counts from the end, then clamps
        assert_eq!(slice(&v, -2, 2), Vec::<i64>::new());
        assert_eq!(slice(&v, -2, 99), vec![40, 50]);
        assert_eq!(slice(&v, -99, 2), vec![10, 20]);
        assert_eq!(slice(&v, 4, 1), Vec::<i64>::new());
        assert_eq!(slice_str("héllo wörld", 1, 4), "éll");
        assert_eq!(slice_str("abc", 2, 99), "c");
        assert_eq!(slice_str("abc", 3, 1), "");
        let t = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0], vec![3]);
        assert_eq!(slice_tensor(&t, 1, 99).to_vec(), vec![2.0, 3.0]);
        assert_eq!(slice_tensor(&t, 2, 1).len(), 0);
    }

    /// A matrix's items are its rows: `slice`, `reverse` and `pop` count
    /// and keep rows, and `sort` and `x in m` of a number are refused.
    #[test]
    fn a_matrix_is_walked_by_its_rows() {
        let m = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0], vec![3, 2]);
        let last = slice_tensor(&m, -1, 3);
        assert_eq!((last.shape().to_vec(), last.to_vec()), (vec![1, 2], vec![5.0, 6.0]));
        assert_eq!(slice_tensor(&m, 0, 5).shape(), &[3, 2]);
        assert_eq!(slice_tensor(&m, 2, 1).shape(), &[0, 2]);
        let r = reverse_tensor(&m);
        assert_eq!((r.shape().to_vec(), r.to_vec()), (vec![3, 2], vec![5.0, 6.0, 3.0, 4.0, 1.0, 2.0]));
        let p = pop_tensor(&m);
        assert_eq!((p.shape().to_vec(), p.to_vec()), (vec![2, 2], vec![1.0, 2.0, 3.0, 4.0]));
        let none = pop_tensor(&pop_tensor(&pop_tensor(&m)));
        assert_eq!(pop_tensor(&none).shape(), &[0, 2]);
        assert!(sort_tensor(&m).is_err());
        assert!(contains_number(&m, 2.0).is_err());
        let v = crate::tensor::CrowTensor::from_vec(vec![3.0, 1.0, 2.0], vec![3]);
        assert_eq!(reverse_tensor(&v).to_vec(), vec![2.0, 1.0, 3.0]);
        assert_eq!(pop_tensor(&v).to_vec(), vec![3.0, 1.0]);
        assert_eq!(sort_tensor(&v).map(|t| t.to_vec()), Ok(vec![1.0, 2.0, 3.0]));
        assert_eq!(contains_number(&v, 2.0), Ok(true));
    }

    #[test]
    fn push_pop_reverse_concat_are_total() {
        assert_eq!(push(vec![1, 2], 3), vec![1, 2, 3]);
        assert_eq!(pop(vec![1, 2, 3]), vec![1, 2]);
        assert_eq!(pop(Vec::<i64>::new()), Vec::<i64>::new());
        assert_eq!(reverse(vec![1, 2, 3]), vec![3, 2, 1]);
        assert_eq!(concat(vec![1, 2], &[3]), vec![1, 2, 3]);
    }

    #[test]
    fn sorts_order_ints_floats_and_strings() {
        assert_eq!(sort_ints(vec![3, 1, 2]), vec![1, 2, 3]);
        assert_eq!(sort_floats(vec![2.5, -1.0, 0.5]), vec![-1.0, 0.5, 2.5]);
        assert_eq!(sort_strs(vec!["pear".into(), "apple".into(), "fig".into()]), vec!["apple", "fig", "pear"]);
        assert_eq!(sort_by(vec![3, 1, 2], |a, b| b.cmp(a)), vec![3, 2, 1]);
    }

    #[test]
    fn rand_follows_the_seed() {
        // the tensor tests share the process-global RNG; seed and draw
        // under the same guard the runtime's own tests use
        let _guard = crate::tensor::tests::rng_lock();
        crate::rng::set_seed(7);
        let a = (rand_float(), rand_int(10).unwrap(), rand_between(1, 6).unwrap());
        crate::rng::set_seed(7);
        let b = (rand_float(), rand_int(10).unwrap(), rand_between(1, 6).unwrap());
        assert_eq!(a, b);
        assert!((0.0..1.0).contains(&a.0));
        assert!((0..10).contains(&a.1));
        assert!((1..=6).contains(&a.2));
        assert!(rand_int(0).is_err());
        assert!(rand_between(3, 2).is_err());
        crate::rng::clear_seed();
    }

    #[test]
    fn join_floats_prints_whole_numbers_bare() {
        assert_eq!(join_floats(&[1.5, 2.0, 3.25], "|"), "1.5|2|3.25");
        assert_eq!(join_floats(&[], ","), "");
        assert_eq!(join_floats(&[-0.0, 1e21], " "), "0 1000000000000000000000");
    }

    #[test]
    fn shell_reports_status_and_trims_the_streams() {
        let sh = shell("printf 'out\n\n'; printf 'err \n' >&2; exit 3").unwrap();
        assert_eq!(sh.status, 3);
        assert_eq!(sh.stdout, "out");
        assert_eq!(sh.stderr, "err");
        assert_eq!(shell("exit 0").unwrap().status, 0);
    }

    #[test]
    fn map_set_and_del() {
        let m = map_set(BTreeMap::new(), "a".to_string(), 1);
        let m = map_set(m, "b".to_string(), 2);
        let m = map_set(m, "a".to_string(), 3);
        assert_eq!(m.get("a"), Some(&3));
        assert_eq!(m.len(), 2);
        let m = map_del(m, &"b".to_string());
        let m = map_del(m, &"zz".to_string());
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn a_moved_vector_grows_in_place() {
        // The whole point: pushing into a vector we own reuses its buffer.
        let mut v: Vec<i64> = Vec::with_capacity(16);
        let before = v.as_ptr();
        for i in 0..10 {
            v = push(v, i);
        }
        assert_eq!(v.as_ptr(), before);
        assert_eq!(v.len(), 10);
    }

    /// A loop walks, and an index reads, what the type decided; a value of
    /// another rank is refused with the reason, never read the other way.
    #[test]
    fn a_walk_and_a_read_follow_the_rank_the_type_decided() {
        let m = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        let v = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0], vec![2]);
        assert_eq!(walk_rows(&m).unwrap().len(), 2);
        assert_eq!(walk_numbers(&v).unwrap(), vec![1.0, 2.0]);
        assert_eq!(row_at(&m, 1).unwrap().to_vec(), vec![3.0, 4.0]);
        assert_eq!(number_at(&v, -1).unwrap(), 2.0);
        assert!(walk_rows(&v).unwrap_err().contains("reads rows of a tensor its type says is a matrix, but the value has shape [2]"));
        assert!(walk_numbers(&m).unwrap_err().contains("a bug in Crow's shape rules"));
        assert!(row_at(&v, 0).unwrap_err().contains("reads a row"));
        assert!(number_at(&m, 0).unwrap_err().contains("reads a number"));
        assert!(row_at(&m, 2).unwrap_err().contains("out of range"));
    }

}
