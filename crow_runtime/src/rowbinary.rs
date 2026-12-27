//! ClickHouse's `RowBinaryWithNamesAndTypes`, decoded straight into a
//! frame: the kernel a driver written in Crow hands the bytes an HTTP
//! query answers (`sys.frame_of_rowbinary`). A column is typed by the
//! header's type name — the integers an int column (a `UInt64` past
//! i64's range is refused with its column, as an int cell holds 64 bits),
//! floats and decimals a float column (a decimal as the float nearest its
//! value, every digit of it read), `Bool` a bool column, dates and
//! datetimes a datetime column in UTC milliseconds, strings, enums (by
//! name), UUIDs, IPs, 128- and 256-bit integers (their exact digits) and
//! arrays (as text) a text column; a
//! `Nullable` cell that is NULL is a missing cell; `LowCardinality` is
//! its inner type. A type no frame cell can hold refuses the whole.
//! The other way, `rowbinary_of_frame` encodes a frame's rows as the
//! table's types name them, for `INSERT … FORMAT RowBinary`.
use crate::frame::{Column, CrowFrame};

/// A column being filled, by the kind its type names.
enum Col {
    Int(Vec<i64>),
    Float(Vec<f64>),
    Str(crate::textcol::TextBuilder),
    Bool(Vec<bool>),
    DateTime(Vec<i64>),
}

#[derive(Debug, Clone)]
enum Ty {
    U8, I8, U16, I16, U32, I32, U64, I64, Wide(usize, bool), F32, F64, Str, Fixed(usize),
    Date, Date32, DateTime, DateTime64(u32), Decimal(usize, u32), Bool,
    Enum8(Vec<(i64, String)>), Enum16(Vec<(i64, String)>), Uuid, Ipv4, Ipv6,
    Nullable(Box<Ty>), Array(Box<Ty>),
    /// What `NULL` and `[]` alone are of: no value at all.
    Nothing,
}

/// A scale its type can have, up to `most` digits: ten to one past it (an
/// answer damaged on its way) had stopped the program.
fn scale_of(text: &str, most: u32) -> Option<u32> {
    text.trim().parse().ok().filter(|scale| *scale <= most)
}

fn parse_type(s: &str) -> Result<Ty, String> {
    let s = s.trim();
    let inner = |prefix: &str| s.strip_prefix(prefix).and_then(|r| r.strip_suffix(')'));
    if let Some(t) = inner("LowCardinality(") { return parse_type(t); }
    if let Some(t) = inner("Nullable(") { return Ok(Ty::Nullable(Box::new(parse_type(t)?))); }
    if let Some(t) = inner("Array(") { return Ok(Ty::Array(Box::new(parse_type(t)?))); }
    // `SimpleAggregateFunction(sum, UInt64)` holds, and reads, what its
    // second part names
    if let Some(args) = inner("SimpleAggregateFunction(") {
        let mut depth = 0;
        let comma = args.char_indices().find(|(_, c)| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            *c == ',' && depth == 0
        });
        let (at, _) = comma.ok_or_else(|| format!("SimpleAggregateFunction without its type: {}", args))?;
        return parse_type(&args[at + 1..]);
    }
    if let Some(n) = inner("FixedString(") { return Ok(Ty::Fixed(n.trim().parse().map_err(|_| format!("FixedString size: {}", n))?)); }
    if s.starts_with("DateTime64(") {
        let args = inner("DateTime64(").unwrap_or("");
        let scale = scale_of(args.split(',').next().unwrap_or("3"), 9).ok_or_else(|| format!("DateTime64 scale: {}", args))?;
        return Ok(Ty::DateTime64(scale));
    }
    if s == "DateTime" || s.starts_with("DateTime(") { return Ok(Ty::DateTime); }
    if let Some(args) = inner("Decimal(") {
        let mut it = args.split(',');
        let p: u32 = it.next().unwrap_or("").trim().parse().map_err(|_| format!("Decimal precision: {}", args))?;
        let sc = scale_of(it.next().unwrap_or(""), 76).ok_or_else(|| format!("Decimal scale: {}", args))?;
        let width = if p <= 9 { 4 } else if p <= 18 { 8 } else if p <= 38 { 16 } else { 32 };
        return Ok(Ty::Decimal(width, sc));
    }
    for (name, width) in [("Decimal32(", 4), ("Decimal64(", 8), ("Decimal128(", 16), ("Decimal256(", 32)] {
        if let Some(sc) = inner(name) { return Ok(Ty::Decimal(width, scale_of(sc, 76).ok_or_else(|| format!("Decimal scale: {}", sc))?)); }
    }
    if s.starts_with("Enum8(") || s.starts_with("Enum16(") {
        let body = s.splitn(2, '(').nth(1).and_then(|r| r.strip_suffix(')')).unwrap_or("");
        let mut pairs = Vec::new();
        // 'name' = value, comma-separated; a name may hold a comma or an escaped quote
        let mut rest = body.trim_start();
        while let Some(r) = rest.strip_prefix('\'') {
            let mut name = String::new();
            let mut chars = r.char_indices();
            let mut end = 0;
            while let Some((i, c)) = chars.next() {
                if c == '\\' { if let Some((_, n)) = chars.next() { name.push(n); } continue; }
                if c == '\'' { end = i + 1; break; }
                name.push(c);
            }
            let after = r[end..].trim_start().strip_prefix('=').ok_or("Enum: '=' expected")?.trim_start();
            let num_end = after.find(',').unwrap_or(after.len());
            let value: i64 = after[..num_end].trim().parse().map_err(|_| format!("Enum value: {}", &after[..num_end]))?;
            pairs.push((value, name));
            rest = after[num_end..].trim_start().strip_prefix(',').unwrap_or("").trim_start();
        }
        return Ok(if s.starts_with("Enum8") { Ty::Enum8(pairs) } else { Ty::Enum16(pairs) });
    }
    Ok(match s {
        "UInt8" => Ty::U8, "Int8" => Ty::I8, "UInt16" => Ty::U16, "Int16" => Ty::I16,
        "UInt32" => Ty::U32, "Int32" => Ty::I32, "UInt64" => Ty::U64, "Int64" => Ty::I64,
        "UInt128" => Ty::Wide(16, false), "Int128" => Ty::Wide(16, true), "UInt256" => Ty::Wide(32, false), "Int256" => Ty::Wide(32, true),
        "Float32" => Ty::F32, "Float64" => Ty::F64, "String" => Ty::Str,
        "Date" => Ty::Date, "Date32" => Ty::Date32, "Bool" => Ty::Bool, "UUID" => Ty::Uuid,
        "IPv4" => Ty::Ipv4, "IPv6" => Ty::Ipv6, "Nothing" => Ty::Nothing,
        other => return Err(format!("a column of type {} is not a frame cell", other)),
    })
}

/// The frame column a type's cells fill.
fn col_of(t: &Ty, n: usize) -> Col {
    match t {
        Ty::Nullable(inner) => col_of(inner, n),
        Ty::U8 | Ty::I8 | Ty::U16 | Ty::I16 | Ty::U32 | Ty::I32 | Ty::U64 | Ty::I64 => Col::Int(Vec::with_capacity(n)),
        Ty::F32 | Ty::F64 | Ty::Decimal(..) => Col::Float(Vec::with_capacity(n)),
        Ty::Bool => Col::Bool(Vec::with_capacity(n)),
        Ty::Date | Ty::Date32 | Ty::DateTime | Ty::DateTime64(_) => Col::DateTime(Vec::with_capacity(n)),
        _ => Col::Str(crate::textcol::TextBuilder::with_capacity(n)),
    }
}

struct Reader<'a> { b: &'a [u8], i: usize }
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.i.checked_add(n).filter(|&e| e <= self.b.len()).ok_or_else(|| format!("the rows end early at byte {}", self.i))?;
        let s = &self.b[self.i..end];
        self.i = end;
        Ok(s)
    }
    /// How many bytes are left: a count the bytes themselves say is no
    /// more than these, and room is made for no more (a page that is not
    /// ClickHouse's, read as one, had asked for more than there is memory).
    fn left(&self) -> usize {
        self.b.len() - self.i
    }
    fn leb(&mut self) -> Result<usize, String> {
        let mut out: u64 = 0;
        let mut shift = 0;
        loop {
            let byte = self.take(1)?[0];
            out |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 { return Ok(out as usize); }
            shift += 7;
            if shift > 63 { return Err("a length too long".into()); }
        }
    }
    fn str(&mut self) -> Result<&'a str, String> {
        let n = self.leb()?;
        std::str::from_utf8(self.take(n)?).map_err(|_| "text that is not UTF-8".to_string())
    }
    fn le<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let s = self.take(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(s);
        Ok(a)
    }
}

fn push_cell(r: &mut Reader, t: &Ty, col: &mut Col, valid: &mut Vec<bool>) -> Result<(), String> {
    let (t, present) = match t {
        Ty::Nullable(inner) => (inner.as_ref(), r.take(1)?[0] == 0),
        t => (t, true),
    };
    valid.push(present);
    if !present {
        match col { Col::Int(v) => v.push(0), Col::Float(v) => v.push(0.0), Col::Str(v) => v.push(""), Col::Bool(v) => v.push(false), Col::DateTime(v) => v.push(0) }
        return Ok(());
    }
    match (t, col) {
        (Ty::U8, Col::Int(v)) => v.push(r.take(1)?[0] as i64),
        (Ty::I8, Col::Int(v)) => v.push(r.take(1)?[0] as i8 as i64),
        (Ty::U16, Col::Int(v)) => v.push(u16::from_le_bytes(r.le()?) as i64),
        (Ty::I16, Col::Int(v)) => v.push(i16::from_le_bytes(r.le()?) as i64),
        (Ty::U32, Col::Int(v)) => v.push(u32::from_le_bytes(r.le()?) as i64),
        (Ty::I32, Col::Int(v)) => v.push(i32::from_le_bytes(r.le()?) as i64),
        // an int cell holds 64 bits signed: a UInt64 past them is refused, as
        // wrapping it had made it negative
        (Ty::U64, Col::Int(v)) => {
            let u = u64::from_le_bytes(r.le()?);
            v.push(i64::try_from(u).map_err(|_| format!("{} is past an int cell's 64 bits — CAST it to String in the query to keep its digits", u))?)
        }
        (Ty::I64, Col::Int(v)) => v.push(i64::from_le_bytes(r.le()?)),
        (Ty::Wide(n, signed), Col::Str(v)) => { let bytes = r.take(*n)?; v.push(&le_int(bytes, *signed).to_string()) }
        (Ty::F32, Col::Float(v)) => v.push(f32::from_le_bytes(r.le()?) as f64),
        (Ty::F64, Col::Float(v)) => v.push(f64::from_le_bytes(r.le()?)),
        (Ty::Decimal(width, scale), Col::Float(v)) => {
            let x = match width {
                4 => decimal_float(i32::from_le_bytes(r.le()?) as i128, *scale),
                8 => decimal_float(i64::from_le_bytes(r.le()?) as i128, *scale),
                16 => decimal_float(i128::from_le_bytes(r.le()?), *scale),
                // every one of a 256-bit decimal's bits (its low 128 had been
                // read alone, and a value past them came back wrong)
                _ => big_decimal_float(&le_int(r.take(32)?, true), *scale),
            };
            v.push(x)
        }
        (Ty::Str, Col::Str(v)) => v.push(r.str()?),
        (Ty::Fixed(n), Col::Str(v)) => { let b = r.take(*n)?; let end = b.iter().rposition(|&c| c != 0).map_or(0, |p| p + 1); v.push(&String::from_utf8_lossy(&b[..end])) }
        (Ty::Date, Col::DateTime(v)) => v.push(u16::from_le_bytes(r.le()?) as i64 * 86_400_000),
        (Ty::Date32, Col::DateTime(v)) => v.push(i32::from_le_bytes(r.le()?) as i64 * 86_400_000),
        (Ty::DateTime, Col::DateTime(v)) => v.push(u32::from_le_bytes(r.le()?) as i64 * 1000),
        (Ty::DateTime64(scale), Col::DateTime(v)) => {
            // (to the millisecond it is in, before 1970 too)
            let ticks = i64::from_le_bytes(r.le()?);
            let ms = if *scale >= 3 { Some(ticks.div_euclid(10i64.pow(scale - 3))) } else { ticks.checked_mul(10i64.pow(3 - scale)) };
            v.push(ms.ok_or_else(|| format!("{} is no time a DateTime64({}) holds", ticks, scale))?)
        }
        (Ty::Bool, Col::Bool(v)) => v.push(r.take(1)?[0] != 0),
        (Ty::Enum8(names), Col::Str(v)) => { let k = r.take(1)?[0] as i8 as i64; v.push(&names.iter().find(|(n, _)| *n == k).map(|(_, s)| s.clone()).unwrap_or_else(|| k.to_string())) }
        (Ty::Enum16(names), Col::Str(v)) => { let k = i16::from_le_bytes(r.le()?) as i64; v.push(&names.iter().find(|(n, _)| *n == k).map(|(_, s)| s.clone()).unwrap_or_else(|| k.to_string())) }
        (Ty::Uuid, Col::Str(v)) => {
            let hi = u64::from_le_bytes(r.le()?);
            let lo = u64::from_le_bytes(r.le()?);
            let h = format!("{:032x}", ((hi as u128) << 64) | lo as u128);
            v.push(&format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
        }
        (Ty::Ipv4, Col::Str(v)) => { let n = u32::from_le_bytes(r.le()?); v.push(&std::net::Ipv4Addr::from(n).to_string()) }
        (Ty::Ipv6, Col::Str(v)) => { let b: [u8; 16] = r.le()?; v.push(&std::net::Ipv6Addr::from(b).to_string()) }
        (Ty::Array(inner), Col::Str(v)) => {
            let n = r.leb()?;
            let mut items = Vec::with_capacity(n.min(r.left()));
            for _ in 0..n {
                let left = r.left();
                items.push(scalar_text(r, inner)?);
                // (a damaged answer's count of values that take no bytes had
                // been filled out to its end)
                if r.left() == left {
                    return Err("an array whose values take no bytes".into());
                }
            }
            v.push(&format!("[{}]", items.join(", ")))
        }
        (Ty::Nothing, _) => return Err("a value of type Nothing, which has none".into()),
        (t, _) => return Err(format!("a column of type {:?} is not a frame cell", t)),
    }
    Ok(())
}

/// A little-endian integer of any width, exactly: two's complement where
/// its type is signed (an `Int128` had shown a negative number as a huge
/// positive one, and a 256-bit one only its low 128 bits).
fn le_int(bytes: &[u8], signed: bool) -> crate::int::IBig {
    let u = crate::int::IBig::from(dashu_int::UBig::from_le_bytes(bytes));
    if signed && bytes.last().is_some_and(|b| b & 0x80 != 0) {
        u - (crate::int::IBig::from(1u8) << (8 * bytes.len()))
    } else {
        u
    }
}

/// Powers of ten a float holds exactly.
const EXACT_TENS: [f64; 23] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22];

/// The float nearest a decimal's value `raw / 10^scale`: two exact floats
/// divide to the nearest one (within 2^53 and ten to the 22nd); past that,
/// the decimal's text read as a float, which rounds once.
fn decimal_float(raw: i128, scale: u32) -> f64 {
    if raw.unsigned_abs() < (1u128 << 53) && (scale as usize) < EXACT_TENS.len() {
        return raw as f64 / EXACT_TENS[scale as usize];
    }
    big_decimal_float(&crate::int::IBig::from(raw), scale)
}

fn big_decimal_float(raw: &crate::int::IBig, scale: u32) -> f64 {
    let all = raw.to_string();
    let (sign, digits) = match all.strip_prefix('-') {
        Some(d) => ("-", d),
        None => ("", all.as_str()),
    };
    let s = scale as usize;
    let text = if s == 0 {
        format!("{}{}", sign, digits)
    } else {
        let padded = format!("{:0>width$}", digits, width = s + 1);
        let (int, frac) = padded.split_at(padded.len() - s);
        format!("{}{}.{}", sign, int, frac)
    };
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// An array's item, as text: numbers, and strings and moments in quotes
fn scalar_text(r: &mut Reader, t: &Ty) -> Result<String, String> {
    let mut col = col_of(t, 1);
    let mut valid = Vec::new();
    push_cell(r, t, &mut col, &mut valid)?;
    if !valid[0] { return Ok("null".into()); }
    Ok(match col {
        Col::Int(v) => v[0].to_string(),
        Col::Float(v) => v[0].to_string(),
        Col::Str(v) => format!("'{}'", v.first().unwrap_or_default()),
        Col::Bool(v) => v[0].to_string(),
        Col::DateTime(v) => format!("'{}'", crate::frame::format_datetime(v[0], 0)),
    })
}

/// The frame the bytes hold, or why they do not.
pub fn frame_of_rowbinary(b: &[u8]) -> Result<CrowFrame, String> {
    let (names, cols, valids) = decode(b)?;
    let data = cols
        .into_iter()
        .map(|c| match c {
            Col::Int(v) => Column::Int(v),
            Col::Float(v) => Column::Float(v),
            Col::Str(v) => Column::Str(v.finish()),
            Col::Bool(v) => Column::Bool(v),
            Col::DateTime(v) => {
                let n = v.len();
                Column::DateTime(v, vec![0; n])
            }
        })
        .collect();
    Ok(CrowFrame::new(names, data, valids))
}

fn decode(b: &[u8]) -> Result<(Vec<String>, Vec<Col>, Vec<Vec<bool>>), String> {
    let mut r = Reader { b, i: 0 };
    let n = r.leb()?;
    if n > r.left() {
        return Err(format!("the rows end early: {} columns in {} bytes", n, r.left()));
    }
    let mut names = Vec::with_capacity(n);
    for _ in 0..n { names.push(r.str()?.to_string()); }
    let mut types = Vec::with_capacity(n);
    for _ in 0..n { types.push(parse_type(r.str()?)?); }
    let guess = b.len() / (n.max(1) * 8);
    let mut cols: Vec<Col> = types.iter().map(|t| col_of(t, guess)).collect();
    let mut valids: Vec<Vec<bool>> = (0..n).map(|_| Vec::with_capacity(guess)).collect();
    while r.i < b.len() {
        let from = r.i;
        for c in 0..n {
            push_cell(&mut r, &types[c], &mut cols[c], &mut valids[c]).map_err(|e| if e.contains("past an int cell") { format!("column '{}': {}", names[c], e) } else { e })?;
        }
        // (rows of no columns had been read without end)
        if r.i == from {
            return Err(format!("a row of no bytes at byte {}", from));
        }
    }
    Ok((names, cols, valids))
}


// ── a frame as RowBinary ─────────────────────────────────────────────

fn put_leb(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_leb(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// A cell of a frame, as the kinds a column holds.
enum Cell<'a> {
    Int(i64),
    Float(f64),
    Str(&'a str),
    Bool(bool),
    /// UTC milliseconds
    Moment(i64),
    /// A vector's numbers (a column of vectors is written as `Array(Float64)`).
    Vector(&'a [f64]),
}

fn cell_at(frame: &CrowFrame, col: usize, row: usize) -> Cell<'_> {
    match frame.data[col].as_ref() {
        Column::Int(v) => Cell::Int(v[row]),
        Column::Float(v) => Cell::Float(v[row]),
        Column::Str(v) => Cell::Str(&v[row]),
        Column::Bool(v) => Cell::Bool(v[row]),
        Column::DateTime(v, _) => Cell::Moment(v[row]),
        Column::Vectors(w, v) => Cell::Vector(&v[row * w..(row + 1) * w]),
    }
}

fn as_int(cell: &Cell, what: &str) -> Result<i64, String> {
    match cell {
        Cell::Int(n) => Ok(*n),
        Cell::Float(x) => Ok(*x as i64),
        Cell::Bool(b) => Ok(i64::from(*b)),
        Cell::Moment(ms) => Ok(ms / 1000),
        Cell::Str(s) => s.trim().parse().map_err(|_| format!("cannot write '{}' as {}", s, what)),
        Cell::Vector(_) => Err(format!("cannot write a vector as {}", what)),
    }
}

/// A cell as the whole number an integer column holds: an int, a float
/// with no fraction, a bool, a moment's seconds, or text of digits (of any
/// size: a 128- or 256-bit column's text).
fn whole(cell: &Cell, what: &str) -> Result<crate::int::IBig, String> {
    match cell {
        Cell::Int(n) => Ok(crate::int::IBig::from(*n)),
        Cell::Float(x) => match crate::int::Int::of_float(*x) {
            Ok(n) if x.fract() == 0.0 => Ok(n.big()),
            _ => Err(format!("cannot write {} as {}: not a whole number", x, what)),
        },
        Cell::Bool(b) => Ok(crate::int::IBig::from(i64::from(*b))),
        Cell::Moment(ms) => Ok(crate::int::IBig::from(ms.div_euclid(1000))),
        Cell::Str(s) => crate::int::Int::parse(s.trim()).map(|n| n.big()).ok_or_else(|| format!("cannot write '{}' as {}", s, what)),
        Cell::Vector(_) => Err(format!("cannot write a vector as {}", what)),
    }
}

/// A whole number as `n` little-endian bytes, two's complement where the
/// type is signed; one the type cannot hold is refused.
fn le_bytes(v: &crate::int::IBig, n: usize, signed: bool, what: &str) -> Result<Vec<u8>, String> {
    let one = crate::int::IBig::from(1u8);
    let bits = 8 * n;
    let (lo, hi) = if signed { (-(one.clone() << (bits - 1)), one.clone() << (bits - 1)) } else { (crate::int::IBig::from(0u8), one.clone() << bits) };
    if *v < lo || *v >= hi {
        return Err(format!("cannot write {} as {}: past its range", v, what));
    }
    let u = if *v < crate::int::IBig::from(0u8) { v + (one << bits) } else { v.clone() };
    let mut bytes = dashu_int::UBig::try_from(u).map_err(|_| format!("cannot write {} as {}", v, what))?.to_le_bytes().to_vec();
    bytes.resize(n, 0);
    Ok(bytes)
}

/// The digits of a decimal's text at a scale, as the whole number a
/// decimal column holds (`12.345` at scale 2 is 1235, a half away from
/// zero). None for text that writes no number.
fn decimal_raw(text: &str, scale: u32) -> Option<crate::int::IBig> {
    use crate::int::IBig;
    let t = text.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let (mant, exp) = match t.find(['e', 'E']) {
        Some(i) => (&t[..i], t[i + 1..].parse::<i64>().ok()?),
        None => (t, 0),
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], &mant[i + 1..]),
        None => (mant, ""),
    };
    if (int.is_empty() && frac.is_empty()) || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits: IBig = format!("0{}{}", int, frac).parse().ok()?;
    // the value is digits * 10^shift at the scale: nothing left of them far
    // below it, and past any decimal's 76 digits far above (ten to a billion,
    // written out, had taken all the memory there was)
    let shift = exp.saturating_sub(frac.len() as i64).saturating_add(i64::from(scale));
    if digits == IBig::from(0u8) || shift < -((int.len() + frac.len()) as i64) {
        return Some(IBig::from(0u8));
    }
    if shift > 76 {
        return None;
    }
    let ten = |k: u64| IBig::from(10u8).pow(k as usize);
    let raw = if shift >= 0 {
        digits * ten(shift as u64)
    } else {
        let d = ten((-shift) as u64);
        let (q, r) = (&digits / &d, &digits % &d);
        if r * IBig::from(2u8) >= d { q + IBig::from(1u8) } else { q }
    };
    Some(if neg { -raw } else { raw })
}

fn as_float(cell: &Cell, what: &str) -> Result<f64, String> {
    match cell {
        Cell::Int(n) => Ok(*n as f64),
        Cell::Float(x) => Ok(*x),
        Cell::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Cell::Moment(ms) => Ok(*ms as f64 / 1000.0),
        Cell::Str(s) => s.trim().parse().map_err(|_| format!("cannot write '{}' as {}", s, what)),
        Cell::Vector(_) => Err(format!("cannot write a vector as {}", what)),
    }
}

/// A cell as UTC milliseconds: a moment as it is, a number as seconds to
/// the nearest (1.001 s had been cut to 1000 ms), text as the frame reads a
/// date or time.
fn as_millis(cell: &Cell, what: &str) -> Result<i64, String> {
    match cell {
        Cell::Moment(ms) => Ok(*ms),
        Cell::Int(n) => n.checked_mul(1000).ok_or_else(|| format!("cannot write {} as {}: past its range", n, what)),
        Cell::Float(x) if (x * 1000.0).abs() < i64::MAX as f64 => Ok((x * 1000.0).round() as i64),
        Cell::Float(x) => Err(format!("cannot write {} as {}: past its range", x, what)),
        Cell::Bool(_) => Err(format!("cannot write a bool as {}", what)),
        Cell::Str(s) => crate::frame::parse_datetime(s).map(|(ms, _)| ms).ok_or_else(|| format!("cannot write '{}' as {}", s, what)),
        Cell::Vector(_) => Err(format!("cannot write a vector as {}", what)),
    }
}

fn as_text(cell: &Cell) -> String {
    match cell {
        Cell::Str(s) => (*s).to_string(),
        Cell::Int(n) => n.to_string(),
        Cell::Float(x) => x.to_string(),
        Cell::Bool(b) => b.to_string(),
        Cell::Moment(ms) => crate::frame::format_datetime(*ms, 0),
        Cell::Vector(v) => format!("[{}]", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ")),
    }
}

fn put_cell(out: &mut Vec<u8>, t: &Ty, cell: &Cell, column: &str) -> Result<(), String> {
    let what = |t: &Ty| format!("column '{}' ({:?})", column, t);
    match t {
        Ty::Nullable(inner) => {
            out.push(0);
            return put_cell(out, inner, cell, column);
        }
        // a whole number the column's type holds, its bytes; one past the
        // type's range, or a float with a fraction, is refused (the bytes had
        // been cut to the type's width: 300 had written 44)
        Ty::U8 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 1, false, &what(t))?),
        Ty::I8 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 1, true, &what(t))?),
        Ty::U16 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 2, false, &what(t))?),
        Ty::I16 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 2, true, &what(t))?),
        Ty::U32 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 4, false, &what(t))?),
        Ty::I32 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 4, true, &what(t))?),
        Ty::U64 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 8, false, &what(t))?),
        Ty::I64 => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, 8, true, &what(t))?),
        Ty::Wide(n, signed) => out.extend_from_slice(&le_bytes(&whole(cell, &what(t))?, *n, *signed, &what(t))?),
        Ty::F32 => out.extend_from_slice(&(as_float(cell, &what(t))? as f32).to_le_bytes()),
        Ty::F64 => out.extend_from_slice(&as_float(cell, &what(t))?.to_le_bytes()),
        // a decimal's digits at its scale, a half away from zero: a float as
        // the shortest text that reads back as it (`x * 10^scale` had rounded
        // 1.005 to 1.00), text as it is written
        Ty::Decimal(width, scale) => {
            let text = match cell {
                Cell::Float(x) if !x.is_finite() => return Err(format!("cannot write {} as {}", x, what(t))),
                Cell::Float(x) => x.to_string(),
                other => as_text(other),
            };
            let raw = decimal_raw(&text, *scale).ok_or_else(|| format!("cannot write '{}' as {}", text, what(t)))?;
            out.extend_from_slice(&le_bytes(&raw, *width, true, &what(t))?);
        }
        Ty::Str => put_str(out, &as_text(cell)),
        Ty::Fixed(n) => {
            let text = as_text(cell);
            let bytes = text.as_bytes();
            if bytes.len() > *n {
                return Err(format!("cannot write '{}' as {}: longer than {}", text, what(t), n));
            }
            out.extend_from_slice(bytes);
            out.extend(std::iter::repeat_n(0, n - bytes.len()));
        }
        // a date or a time the column's type holds; one before 1970 or past
        // its last is refused (its days had been cut to the type's width:
        // 1960-01-01 had been written as 2139-06-07)
        Ty::Date => {
            let ms = as_millis(cell, &what(t))?;
            let days = u16::try_from(ms.div_euclid(86_400_000)).map_err(|_| outside(ms, &what(t)))?;
            out.extend_from_slice(&days.to_le_bytes());
        }
        Ty::Date32 => {
            let ms = as_millis(cell, &what(t))?;
            let days = i32::try_from(ms.div_euclid(86_400_000)).map_err(|_| outside(ms, &what(t)))?;
            out.extend_from_slice(&days.to_le_bytes());
        }
        Ty::DateTime => {
            let ms = as_millis(cell, &what(t))?;
            let secs = u32::try_from(ms.div_euclid(1000)).map_err(|_| outside(ms, &what(t)))?;
            out.extend_from_slice(&secs.to_le_bytes());
        }
        Ty::DateTime64(scale) => {
            let ms = as_millis(cell, &what(t))?;
            let ticks = match scale.checked_sub(3) {
                Some(more) => 10i64.checked_pow(more).and_then(|k| ms.checked_mul(k)).ok_or_else(|| outside(ms, &what(t)))?,
                None => ms.div_euclid(10i64.pow(3 - scale)),
            };
            out.extend_from_slice(&ticks.to_le_bytes());
        }
        Ty::Bool => out.push(u8::from(match cell {
            Cell::Bool(b) => *b,
            other => as_int(other, &what(t))? != 0,
        })),
        Ty::Enum8(names) | Ty::Enum16(names) => {
            let value = match cell {
                Cell::Str(s) => names.iter().find(|(_, n)| n == s).map(|(v, _)| *v).ok_or_else(|| format!("cannot write '{}' as {}: no such name", s, what(t)))?,
                other => {
                    let n = as_int(other, &what(t))?;
                    if !names.iter().any(|(v, _)| *v == n) {
                        return Err(format!("cannot write {} as {}: none of its numbers", n, what(t)));
                    }
                    n
                }
            };
            if matches!(t, Ty::Enum8(_)) {
                out.push(value as i8 as u8);
            } else {
                out.extend_from_slice(&(value as i16).to_le_bytes());
            }
        }
        Ty::Uuid => {
            let text = as_text(cell);
            let hex: String = text.chars().filter(|c| *c != '-').collect();
            // (thirty-two digits: `abc` had been read as the number it writes)
            let whole = hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit());
            let x = u128::from_str_radix(&hex, 16).ok().filter(|_| whole).ok_or_else(|| format!("cannot write '{}' as {}", text, what(t)))?;
            out.extend_from_slice(&((x >> 64) as u64).to_le_bytes());
            out.extend_from_slice(&(x as u64).to_le_bytes());
        }
        Ty::Ipv4 => {
            let text = as_text(cell);
            let ip: std::net::Ipv4Addr = text.parse().map_err(|_| format!("cannot write '{}' as {}", text, what(t)))?;
            out.extend_from_slice(&u32::from(ip).to_le_bytes());
        }
        Ty::Ipv6 => {
            let text = as_text(cell);
            let ip: std::net::Ipv6Addr = text.parse().map_err(|_| format!("cannot write '{}' as {}", text, what(t)))?;
            out.extend_from_slice(&ip.octets());
        }
        Ty::Array(inner) => match (cell, inner.as_ref()) {
            // a column of vectors as `Array(Float64)` (or of another number
            // type): the count as a varint, then each number
            (Cell::Vector(v), item) if matches!(item, Ty::F32 | Ty::F64 | Ty::U8 | Ty::I8 | Ty::U16 | Ty::I16 | Ty::U32 | Ty::I32 | Ty::U64 | Ty::I64) => {
                put_leb(out, v.len() as u64);
                for x in v.iter() {
                    put_cell(out, item, &Cell::Float(*x), column)?;
                }
            }
            _ => return Err(format!("cannot write {} from a frame's cell", what(t))),
        },
        Ty::Nothing => return Err(format!("cannot write {}: it holds no value", what(t))),
    }
    Ok(())
}

/// Why a moment is not written: the column's type holds none so early, or
/// so late.
fn outside(ms: i64, what: &str) -> String {
    format!("cannot write {} as {}: past its range", crate::frame::format_datetime(ms, 0), what)
}

/// A missing cell: NULL where the column can hold one, else the type's
/// own nothing — 0, an empty string, the epoch.
fn put_missing(out: &mut Vec<u8>, t: &Ty, column: &str) -> Result<(), String> {
    match t {
        Ty::Nullable(_) => {
            out.push(1);
            Ok(())
        }
        Ty::Str | Ty::Fixed(_) | Ty::Uuid | Ty::Ipv4 | Ty::Ipv6 | Ty::Enum8(_) | Ty::Enum16(_) => put_cell(out, t, &Cell::Str(match t { Ty::Uuid => "00000000-0000-0000-0000-000000000000", Ty::Ipv4 => "0.0.0.0", Ty::Ipv6 => "::", Ty::Enum8(n) | Ty::Enum16(n) => n.first().map_or("", |(_, s)| s.as_str()), _ => "" }), column),
        Ty::Array(_) => {
            put_leb(out, 0);
            Ok(())
        }
        other => put_cell(out, other, &Cell::Int(0), column),
    }
}

/// A frame's rows as RowBinary, column by column as `types` names each
/// (the table's types, as `DESCRIBE` says them, one per frame column, in
/// the frame's order): what `INSERT INTO t (…) FORMAT RowBinary` takes
/// after the statement. A cell a type cannot hold refuses the whole,
/// naming the column.
pub fn rowbinary_of_frame(frame: &CrowFrame, types: &[String]) -> Result<Vec<u8>, String> {
    if types.len() != frame.ncols() {
        return Err(format!("{} types for {} columns", types.len(), frame.ncols()));
    }
    let parsed: Vec<Ty> = types.iter().map(|t| parse_type(t)).collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(frame.nrows() * frame.ncols() * 8);
    for row in 0..frame.nrows() {
        for col in 0..frame.ncols() {
            if !frame.validity[col][row] {
                put_missing(&mut out, &parsed[col], &frame.columns[col])?;
            } else {
                put_cell(&mut out, &parsed[col], &cell_at(frame, col, row), &frame.columns[col])?;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(h: &str) -> Vec<u8> {
        (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
    }

    /// Every kind of column ClickHouse answered for one row, decoded as
    /// the frame holds it: the server's own bytes (the query that made
    /// them is in the measurement's notes)
    #[test]
    fn every_column_kind_decodes_as_the_frame_holds_it() {
        let blob = unhex("12016101620163016401650166016701680169016a016b016c016d016e016f0170017101720555496e743805496e74363407466c6f6174363406537472696e670f4e756c6c61626c652855496e743829104e756c6c61626c6528537472696e672904446174650f4461746554696d6528275554432729144461746554696d65363428332c202755544327290e446563696d616c2831382c20322904426f6f6c17456e756d3828277827203d20312c20277927203d203229164c6f7743617264696e616c69747928537472696e672904555549440e4669786564537472696e672833290c41727261792855496e74382907466c6f617433320655496e74363401fbffffffffffffff00000000000004400268690003010c4d257d936503d920c88c010000d2040000000000000101026c63e711b35c04c4f061a0dbd36a00a67b906162000201020000c03fffffffffffffff7f");
        let f = frame_of_rowbinary(&blob).unwrap();
        assert_eq!(f.columns, ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r"]);
        let col = |name: &str| -> (&Column, Vec<bool>) {
            let i = f.columns.iter().position(|c| c == name).unwrap();
            (&f.data[i], f.validity[i].to_vec())
        };
        assert!(matches!(col("a").0, Column::Int(v) if v == &[1]));
        assert!(matches!(col("b").0, Column::Int(v) if v == &[-5]));
        assert!(matches!(col("c").0, Column::Float(v) if v == &[2.5]));
        assert!(matches!(col("d").0, Column::Str(v) if v.to_vec() == ["hi"]));
        assert!(matches!(col("e"), (Column::Int(v), valid) if v == &[3] && valid[..] == [true]));
        assert!(matches!(col("f"), (Column::Str(v), valid) if v.to_vec() == [""] && valid[..] == [false]));
        assert!(matches!(col("g").0, Column::DateTime(v, _) if v == &[1_704_153_600_000]));
        assert!(matches!(col("h").0, Column::DateTime(v, _) if v == &[1_704_164_645_000]));
        assert!(matches!(col("i").0, Column::DateTime(v, _) if v == &[1_704_164_645_123]));
        assert!(matches!(col("j").0, Column::Float(v) if (v[0] - 12.34).abs() < 1e-9));
        assert!(matches!(col("k").0, Column::Bool(v) if v == &[true]));
        assert!(matches!(col("l").0, Column::Str(v) if v.to_vec() == ["x"]));
        assert!(matches!(col("m").0, Column::Str(v) if v.to_vec() == ["lc"]));
        assert!(matches!(col("n").0, Column::Str(v) if v.to_vec() == ["61f0c404-5cb3-11e7-907b-a6006ad3dba0"]));
        assert!(matches!(col("o").0, Column::Str(v) if v.to_vec() == ["ab"]));
        assert!(matches!(col("p").0, Column::Str(v) if v.to_vec() == ["[1, 2]"]));
        assert!(matches!(col("q").0, Column::Float(v) if v == &[1.5]));
        assert!(matches!(col("r").0, Column::Int(v) if v == &[i64::MAX]));
    }

    /// A UInt64 past an int cell's 64 bits is refused with its column, where
    /// wrapping had made it -1; 128- and 256-bit integers keep their digits
    /// and their sign; a decimal is the float nearest its value, every one
    /// of a 256-bit decimal's bits read
    #[test]
    fn wide_integers_and_decimals_keep_their_digits() {
        fn blob(types: &[&str], rows: &[u8]) -> Vec<u8> {
            let mut b = vec![types.len() as u8];
            for (i, _) in types.iter().enumerate() {
                let name = format!("c{}", i);
                b.push(name.len() as u8);
                b.extend_from_slice(name.as_bytes());
            }
            for t in types {
                b.push(t.len() as u8);
                b.extend_from_slice(t.as_bytes());
            }
            b.extend_from_slice(rows);
            b
        }
        let past = blob(&["UInt64"], &u64::MAX.to_le_bytes());
        assert_eq!(frame_of_rowbinary(&past).unwrap_err(), "column 'c0': 18446744073709551615 is past an int cell's 64 bits — CAST it to String in the query to keep its digits");
        let fits = blob(&["UInt64"], &(i64::MAX as u64).to_le_bytes());
        assert!(matches!(frame_of_rowbinary(&fits).unwrap().data[0].as_ref(), Column::Int(v) if v == &[i64::MAX]));
        let mut rows = Vec::new();
        rows.extend_from_slice(&(-5i128).to_le_bytes());
        rows.extend_from_slice(&u128::MAX.to_le_bytes());
        // -2^200 as an Int256: two's complement over 32 bytes
        let mut neg = [0u8; 32];
        neg[25] = 0xff;
        neg[26..].fill(0xff);
        rows.extend_from_slice(&neg);
        let f = frame_of_rowbinary(&blob(&["Int128", "UInt128", "Int256"], &rows)).unwrap();
        let text = |i: usize| match f.data[i].as_ref() { Column::Str(v) => v.to_vec()[0].clone(), _ => String::new() };
        assert_eq!(text(0), "-5");
        assert_eq!(text(1), u128::MAX.to_string());
        assert_eq!(text(2), (-(crate::int::IBig::from(1u8) << 200)).to_string());
        // a Decimal256(2) of 2^130 + 5 hundredths: its high bits count
        let mut d = [0u8; 32];
        d[16] = 4;
        d[0] = 5;
        let f = frame_of_rowbinary(&blob(&["Decimal256(2)"], &d)).unwrap();
        let want = "13611294676837538538534984297270728458.29".parse::<f64>().unwrap();
        assert!(matches!(f.data[0].as_ref(), Column::Float(v) if v[0] == want), "{:?}", f.data[0]);
        // a Decimal128(10) past a float's 53 bits is the float nearest it
        let raw: i128 = 123_456_789_012_345_678_901_234_567;
        let f = frame_of_rowbinary(&blob(&["Decimal128(10)"], &raw.to_le_bytes())).unwrap();
        assert!(matches!(f.data[0].as_ref(), Column::Float(v) if v[0] == "12345678901234567.8901234567".parse::<f64>().unwrap()));
    }

    /// A frame encoded as a table's types, decoded again, is the frame: every
    /// kind of cell, a missing cell as NULL where the type holds one and
    /// as nothing where it does not, and a cell a type cannot hold refused
    #[test]
    fn a_frame_encoded_is_the_frame_decoded() {
        let frame = CrowFrame::new(
            vec!["n".into(), "x".into(), "s".into(), "b".into(), "t".into(), "d".into(), "e".into(), "u".into()],
            vec![
                Column::Int(vec![1, -2, 0]),
                Column::Float(vec![2.5, 0.0, 12.34]),
                Column::strs(vec!["hi".into(), "".into(), "yo".into()]),
                Column::Bool(vec![true, false, true]),
                Column::DateTime(vec![1_704_164_645_123, 0, 86_400_000], vec![0, 0, 0]),
                Column::strs(vec!["x".into(), "y".into(), "x".into()]),
                Column::strs(vec!["61f0c404-5cb3-11e7-907b-a6006ad3dba0".into(), "".into(), "61f0c404-5cb3-11e7-907b-a6006ad3dba0".into()]),
                Column::Int(vec![7, 8, 9]),
            ],
            vec![vec![true, true, true], vec![true, false, true], vec![true, false, true], vec![true; 3], vec![true, true, true], vec![true; 3], vec![true, false, true], vec![true, true, false]],
        );
        let types: Vec<String> = ["Int64", "Nullable(Float64)", "Nullable(String)", "Bool", "DateTime64(3, 'UTC')", "Enum8('x' = 1, 'y' = 2)", "Nullable(UUID)", "UInt8"].iter().map(|s| s.to_string()).collect();
        let bytes = rowbinary_of_frame(&frame, &types).unwrap();
        // a header the decoder reads: the names and the types, then the rows
        let mut blob = vec![8u8];
        for name in &frame.columns {
            blob.push(name.len() as u8);
            blob.extend_from_slice(name.as_bytes());
        }
        for t in &types {
            blob.push(t.len() as u8);
            blob.extend_from_slice(t.as_bytes());
        }
        blob.extend_from_slice(&bytes);
        let back = frame_of_rowbinary(&blob).unwrap();
        assert_eq!(back.columns, frame.columns);
        assert_eq!(back.nrows(), 3);
        assert!(matches!(back.data[0].as_ref(), Column::Int(v) if v == &[1, -2, 0]));
        assert!(matches!((back.data[1].as_ref(), &back.validity[1].to_vec()[..]), (Column::Float(v), [true, false, true]) if v[0] == 2.5 && v[2] == 12.34));
        assert!(matches!((back.data[2].as_ref(), &back.validity[2].to_vec()[..]), (Column::Str(v), [true, false, true]) if &v[0] == "hi" && &v[2] == "yo"));
        assert!(matches!(back.data[3].as_ref(), Column::Bool(v) if v == &[true, false, true]));
        assert!(matches!(back.data[4].as_ref(), Column::DateTime(v, _) if v == &[1_704_164_645_123, 0, 86_400_000]));
        assert!(matches!(back.data[5].as_ref(), Column::Str(v) if v.to_vec() == ["x", "y", "x"]));
        assert!(matches!(&back.validity[6].to_vec()[..], [true, false, true]));
        // a missing cell where the type holds no NULL is its nothing
        assert!(matches!(back.data[7].as_ref(), Column::Int(v) if v == &[7, 8, 0]));
        // a cell a type cannot hold, and a type count that does not fit
        let bad = CrowFrame::new(vec!["n".into()], vec![Column::strs(vec!["x".into()])], vec![vec![true]]);
        assert_eq!(rowbinary_of_frame(&bad, &["UInt8".to_string()]).unwrap_err(), "cannot write 'x' as column 'n' (U8)");
        assert_eq!(rowbinary_of_frame(&bad, &[]).unwrap_err(), "0 types for 1 columns");
        // a number past its type's range, or with a fraction where a whole one
        // is taken, is refused where its bytes had been cut; a decimal is its
        // digits at its scale, a half away from zero
        let n = CrowFrame::new(vec!["n".into()], vec![Column::Int(vec![300])], vec![vec![true]]);
        assert_eq!(rowbinary_of_frame(&n, &["UInt8".to_string()]).unwrap_err(), "cannot write 300 as column 'n' (U8): past its range");
        let x = CrowFrame::new(vec!["x".into()], vec![Column::Float(vec![2.5])], vec![vec![true]]);
        assert_eq!(rowbinary_of_frame(&x, &["Int64".to_string()]).unwrap_err(), "cannot write 2.5 as column 'x' (I64): not a whole number");
        let d = CrowFrame::new(vec!["d".into()], vec![Column::Float(vec![1.005, -2.345, 0.1])], vec![vec![true; 3]]);
        let bytes = rowbinary_of_frame(&d, &["Decimal(9, 2)".to_string()]).unwrap();
        let raws: Vec<i32> = bytes.chunks(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        assert_eq!(raws, [101, -235, 10]);
        assert_eq!(decimal_raw("12.345", 2), Some(crate::int::IBig::from(1235)));
        assert_eq!(decimal_raw("1e3", 1), Some(crate::int::IBig::from(10000)));
        assert_eq!(decimal_raw("x", 1), None);
        let w = CrowFrame::new(vec!["w".into()], vec![Column::strs(vec!["-170141183460469231731687303715884105728".into()])], vec![vec![true]]);
        assert_eq!(rowbinary_of_frame(&w, &["Int128".to_string()]).unwrap(), i128::MIN.to_le_bytes().to_vec());
    }

    /// Bytes that end inside a row, and a type no cell holds, are refused
    /// with the reason
    #[test]
    fn short_bytes_and_a_type_no_cell_holds_are_refused() {
        let mut blob = unhex("12016101620163016401650166016701680169016a016b016c016d016e016f0170017101720555496e743805496e74363407466c6f6174363406537472696e670f4e756c6c61626c652855496e743829104e756c6c61626c6528537472696e672904446174650f4461746554696d6528275554432729144461746554696d65363428332c202755544327290e446563696d616c2831382c20322904426f6f6c17456e756d3828277827203d20312c20277927203d203229164c6f7743617264696e616c69747928537472696e672904555549440e4669786564537472696e672833290c41727261792855496e74382907466c6f617433320655496e74363401fbffffffffffffff00000000000004400268690003010c4d257d936503d920c88c010000d2040000000000000101026c63e711b35c04c4f061a0dbd36a00a67b906162000201020000c03fffffffffffffffff");
        blob.truncate(blob.len() - 3);
        assert_eq!(frame_of_rowbinary(&blob).unwrap_err(), "the rows end early at byte 330");
        // one column `t` of type Tuple(UInt8, UInt8)
        let tuple = [&[1u8, 1, b't', 19][..], b"Tuple(UInt8, UInt8)", &[1, 2]].concat();
        assert_eq!(frame_of_rowbinary(&tuple).unwrap_err(), "a column of type Tuple(UInt8, UInt8) is not a frame cell");
        assert_eq!(frame_of_rowbinary(&[]).unwrap_err(), "the rows end early at byte 0");
        // a header alone is a frame with columns and no rows
        let empty = [&[1u8, 1, b'n', 5][..], b"UInt8"].concat();
        let f = frame_of_rowbinary(&empty).unwrap();
        assert_eq!((f.columns.clone(), f.nrows()), (vec!["n".to_string()], 0));
    }

    /// `SELECT NULL` and `SELECT []` hold no value, and a
    /// `SimpleAggregateFunction` column (a rollup's) holds its second
    /// part's: each had been refused as no frame cell
    #[test]
    fn a_column_of_nothing_and_a_simple_aggregate_are_read() {
        let one = |ty: &str, row: &[u8]| frame_of_rowbinary(&[&[1u8, 1, b'x', ty.len() as u8][..], ty.as_bytes(), row].concat());
        let f = one("Nullable(Nothing)", &[1]).unwrap();
        assert_eq!((f.nrows(), f.validity[0].to_vec()), (1, vec![false]));
        assert!(matches!(one("Array(Nothing)", &[0]).unwrap().data[0].as_ref(), Column::Str(v) if v.to_vec() == ["[]"]));
        let f = one("SimpleAggregateFunction(sum, UInt64)", &7u64.to_le_bytes()).unwrap();
        assert!(matches!(f.data[0].as_ref(), Column::Int(v) if v == &[7]));
        let f = one("SimpleAggregateFunction(groupUniqArrayArray(2, 3), Nullable(Decimal(9, 2)))", &[0, 0xd2, 4, 0, 0]).unwrap();
        assert!(matches!(f.data[0].as_ref(), Column::Float(v) if v == &[12.34]));
    }

    /// A count no bytes stand behind is refused before room is made for it:
    /// an answer that is not ClickHouse's had asked for more than there is
    /// memory, and ended the program
    #[test]
    fn a_count_past_the_bytes_there_are_is_refused() {
        let huge = [0xffu8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f];
        assert_eq!(frame_of_rowbinary(&huge).unwrap_err(), format!("the rows end early: {} columns in 0 bytes", i64::MAX));
        let row = [&[1u8, 1, b'x', 12][..], b"Array(UInt8)", &huge].concat();
        assert_eq!(frame_of_rowbinary(&row).unwrap_err(), format!("the rows end early at byte {}", row.len()));
    }

    /// A moment, an enum's number or a UUID the column's type cannot hold is
    /// refused with its column, where another value had been written:
    /// 1960-01-01 as 2139-06-07 in a `Date`, 2150-01-01 as 1970-07-28
    #[test]
    fn a_value_its_type_cannot_hold_is_refused() {
        let day = 86_400_000i64;
        let write = |c: Column, ty: &str| rowbinary_of_frame(&CrowFrame::new(vec!["x".into()], vec![c], vec![vec![true]]), &[ty.to_string()]);
        let moment = |ms: i64| Column::DateTime(vec![ms], vec![0]);
        assert_eq!(write(moment(-3653 * day), "Date").unwrap_err(), "cannot write 1960-01-01 as column 'x' (Date): past its range");
        assert_eq!(write(moment(65535 * day), "Date").unwrap(), u16::MAX.to_le_bytes());
        assert!(write(moment(65536 * day), "Date").unwrap_err().ends_with("(Date): past its range"));
        assert!(write(moment(-1000), "DateTime").unwrap_err().ends_with("(DateTime): past its range"));
        assert_eq!(write(moment(u32::MAX as i64 * 1000), "DateTime").unwrap(), u32::MAX.to_le_bytes());
        assert!(write(moment((u32::MAX as i64 + 1) * 1000), "DateTime").is_err());
        assert_eq!(write(moment(-3653 * day), "Date32").unwrap(), (-3653i32).to_le_bytes());
        // the hundredth of a second before 1970 is not the one after it
        assert_eq!(write(moment(-5), "DateTime64(2)").unwrap(), (-1i64).to_le_bytes());
        assert!(write(moment(i64::MAX / 1000), "DateTime64(9)").unwrap_err().ends_with("past its range"));
        assert_eq!(write(Column::Int(vec![i64::MAX]), "DateTime").unwrap_err(), "cannot write 9223372036854775807 as column 'x' (DateTime): past its range");
        assert_eq!(write(Column::Float(vec![1.001]), "DateTime64(3)").unwrap(), 1001i64.to_le_bytes());
        assert!(write(Column::Float(vec![f64::NAN]), "DateTime").unwrap_err().ends_with("past its range"));
        assert_eq!(write(Column::Int(vec![2]), "Enum8('a' = 1)").unwrap_err(), "cannot write 2 as column 'x' (Enum8([(1, \"a\")])): none of its numbers");
        assert_eq!(write(Column::Int(vec![1]), "Enum8('a' = 1)").unwrap(), [1]);
        assert!(write(Column::strs(vec!["abc".into()]), "UUID").unwrap_err().starts_with("cannot write 'abc' as column 'x'"));
    }

    /// A decoded column of few distinct values is held by a dictionary,
    /// one of many plain; both read back as they were written.
    #[test]
    fn a_decoded_text_column_is_coded_where_its_values_are_few() {
        let symbols: Vec<String> = (0..600).map(|i| ["AAPL", "MSFT", "NVDA"][i % 3].to_string()).collect();
        let notes: Vec<String> = (0..600).map(|i| format!("note {}", i)).collect();
        let f = CrowFrame::new(vec!["sym".into(), "note".into()], vec![Column::strs(symbols.clone()), Column::strs(notes.clone())], vec![vec![true; 600], vec![true; 600]]);
        let types: Vec<String> = ["String", "String"].iter().map(|s| s.to_string()).collect();
        let rows = rowbinary_of_frame(&f, &types).expect("encodes");
        // the header the decoder reads: the names and the types, then the rows
        let mut blob = vec![2u8];
        for name in &f.columns {
            blob.push(name.len() as u8);
            blob.extend_from_slice(name.as_bytes());
        }
        for t in &types {
            blob.push(t.len() as u8);
            blob.extend_from_slice(t.as_bytes());
        }
        blob.extend_from_slice(&rows);
        let back = frame_of_rowbinary(&blob).expect("decodes");
        assert_eq!(back, f);
        assert!(matches!(back.data[0].as_ref(), Column::Str(t) if t.dictionary().is_some_and(|(_, v)| v.len() == 3)));
        assert!(matches!(back.data[1].as_ref(), Column::Str(t) if t.dictionary().is_none()));
    }

    /// The bytes a header, a row and a cell hold, for the tests below
    fn answer(types: &[&str], rows: &[u8]) -> Vec<u8> {
        let mut b = vec![types.len() as u8];
        for i in 0..types.len() {
            b.extend_from_slice(&[2, b'c', b'0' + i as u8]);
        }
        for t in types {
            b.push(t.len() as u8);
            b.extend_from_slice(t.as_bytes());
        }
        b.extend_from_slice(rows);
        b
    }

    /// What `f` answers, or a failure where it takes more than ten seconds
    fn in_time<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(f()));
        told.recv_timeout(std::time::Duration::from_secs(10)).expect("an answer in time")
    }

    /// An answer damaged on its way is refused: rows of no columns, or of a
    /// text of no bytes, had been read without end, and a scale no type has
    /// had stopped the program
    #[test]
    fn an_answer_whose_rows_take_no_bytes_is_refused() {
        let told = |bytes: Vec<u8>| in_time(move || frame_of_rowbinary(&bytes).err());
        assert_eq!(told(vec![0, 1]), Some("a row of no bytes at byte 1".to_string()));
        assert_eq!(told(answer(&["FixedString(0)"], &[1])), Some("a row of no bytes at byte 19".to_string()));
        assert_eq!(told(answer(&["Array(FixedString(0))"], &[0xff, 0xff, 0xff, 0xff, 0x0f])), Some("an array whose values take no bytes".to_string()));
        assert_eq!(told(answer(&["DateTime64(200)"], &[0; 8])), Some("DateTime64 scale: 200".to_string()));
        assert_eq!(told(answer(&["Decimal(9, 4000000000)"], &[1, 0, 0, 0])), Some("Decimal scale: 9, 4000000000".to_string()));
        assert!(told(answer(&["DateTime64(0)"], &i64::MAX.to_le_bytes())).is_some());
        assert_eq!(frame_of_rowbinary(&[0]).map(|f| f.nrows()), Ok(0));
    }

    /// A time before 1970 reads to the millisecond it is in, as text of it
    /// does (its fraction had been cut toward 1970), and an array's dates
    /// show as dates (they had shown as milliseconds)
    #[test]
    fn a_time_before_1970_is_read_as_its_text_is() {
        let f = frame_of_rowbinary(&answer(&["DateTime64(6)", "Array(Date)"], &[&(-1i64).to_le_bytes()[..], &[2, 1, 0, 2, 0]].concat())).unwrap();
        assert_eq!(crate::frame::parse_datetime("1969-12-31T23:59:59.999999").map(|(ms, _)| ms), Some(-1));
        assert!(matches!(f.data[0].as_ref(), Column::DateTime(v, _) if v == &[-1]), "{:?}", f.data[0]);
        assert!(matches!(f.data[1].as_ref(), Column::Str(v) if &v[0] == "['1970-01-02', '1970-01-03']"), "{:?}", f.data[1]);
    }

    /// A missing vector is an empty array, the nothing an `Array` has (the
    /// whole frame had been refused), and a decimal's text with an exponent
    /// past any decimal's digits is refused at once (ten to it had been
    /// written out in full)
    #[test]
    fn a_missing_vector_and_a_decimal_far_out_are_written() {
        let v = CrowFrame::new(vec!["e".into()], vec![Column::Vectors(2, vec![1.0, 2.0, 0.0, 0.0])], vec![vec![true, false]]);
        assert_eq!(rowbinary_of_frame(&v, &["Array(UInt8)".to_string()]).unwrap(), vec![2, 1, 2, 0]);
        let raw = |t: &'static str, scale: u32| in_time(move || decimal_raw(t, scale).map(|n| n.to_string()));
        assert_eq!((raw("1e999999999", 2), raw("-1e9223372036854775807", 2)), (None, None));
        for zero in ["1e-999999999", "0e999999999", "7e-9223372036854775808", "0.004"] {
            assert_eq!(raw(zero, 2).as_deref(), Some("0"), "{}", zero);
        }
        assert_eq!((raw("0.005", 2), raw("-12.345", 2), raw("1e60", 2)), (Some("1".into()), Some("-1235".into()), Some(format!("1{}", "0".repeat(62)))));
    }
}
