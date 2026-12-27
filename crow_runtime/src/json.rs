//! What both modes agree a parsed JSON value is, where the compiled
//! program keeps it as `serde_json::Value` and the interpreter has
//! already turned it into arrays, maps and strings.

/// `len[]` of a parsed JSON value: items of an array, keys of an object,
/// characters of a string; anything else has no length and counts 0, as
/// the interpreter's value of the same text would.
pub fn len(v: &serde_json::Value) -> i64 {
    match v {
        serde_json::Value::Array(a) => a.len() as i64,
        serde_json::Value::Object(o) if not_finite(v).is_none() => o.len() as i64,
        serde_json::Value::String(s) => s.chars().count() as i64,
        _ => 0,
    }
}

/// A JSON value, as a generated program names it without naming serde.
pub type Json = serde_json::Value;

/// The one key of the object a parsed value holds NaN or an infinite float
/// in: JSON has no number for either, and a cell of a frame's column whose
/// kind nothing told the compiler is held as a parsed value. Every reader
/// here reads it as the float it is (`not_finite`), and encoded it is
/// `null`, as any such float is. (The cell had been `null` itself, a value
/// that failed where the interpreter reads NaN: a function of a frame's
/// column that a loaded file's column is handed to as well; Finch's market
/// package.)
const FLOAT: &str = "\u{0}float";

/// A float as a parsed value holds it, NaN and the infinities too.
pub fn of_float(f: f64) -> Json {
    if f.is_finite() { serde_json::json!(f) } else { object(vec![(FLOAT, Json::String(f.to_string()))]) }
}

/// The float a parsed value holds that JSON has no number for: NaN or an
/// infinity, and none for any other value.
pub fn not_finite(v: &Json) -> Option<f64> {
    match v {
        Json::Object(m) if m.len() == 1 => m.get(FLOAT)?.as_str()?.parse().ok(),
        _ => None,
    }
}

/// Whether a parsed value is a number, NaN and the infinities too.
fn is_number(v: &Json) -> bool {
    v.is_number() || not_finite(v).is_some()
}

/// JSON's `null`: what a value that failed encodes as.
pub fn null() -> Json {
    serde_json::Value::Null
}

/// A record's JSON: an object of its fields.
pub fn object(fields: Vec<(&str, Json)>) -> Json {
    serde_json::Value::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// `json[text]`: the value the text is. A top-level `null` is an error of
/// reason `null` (spec, json[]); text that is no JSON is the parser's
/// reason. (Nor is one that writes the key NaN is held by: `{"\u0000float":
/// "NaN"}` had been read as a number no comparison holds for.)
pub fn parse(s: &str) -> Result<serde_json::Value, String> {
    fn writes_a_float(v: &Json) -> bool {
        not_finite(v).is_some()
            || match v {
                Json::Array(items) => items.iter().any(writes_a_float),
                Json::Object(m) => m.values().any(writes_a_float),
                _ => false,
            }
    }
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(serde_json::Value::Null) => Err("null".to_string()),
        Ok(v) if s.contains("\\u0000") && writes_a_float(&v) => Err(format!("invalid JSON: a map whose one key is {:?}", FLOAT)),
        Ok(v) => Ok(v),
        Err(e) => Err(format!("invalid JSON: {}", e)),
    }
}

/// What a loop walks of a parsed JSON value, as the interpreter walks the
/// value it parsed to: a list's items — a list of numbers' numbers, whole
/// ones as ints — each still a parsed value; anything else is no list.
/// (Compiled, a loop over a parsed value did not build.)
pub fn items(v: &serde_json::Value) -> Result<Vec<serde_json::Value>, String> {
    use serde_json::Value;
    match v {
        Value::Array(items) if !items.is_empty() && items.iter().all(is_number) => Ok(items.iter().map(whole_or_float).collect()),
        Value::Array(items) => Ok(items.clone()),
        _ => Err("for loop requires an array".to_string()),
    }
}

/// `type[j]` of a parsed JSON value: the word the interpreter's value of it
/// says (a list of numbers is an array there too, `null` an error).
pub fn type_word(v: &serde_json::Value) -> &'static str {
    match v {
        _ if not_finite(v).is_some() => "float",
        serde_json::Value::Object(_) => "map",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::String(_) => "str",
        // (a whole number past i64 within u64 is an int too: it had been
        // called a float; Rosetta Code, JSON)
        serde_json::Value::Number(n) if n.is_i64() || n.is_u64() => "int",
        serde_json::Value::Number(_) => "float",
        serde_json::Value::Bool(_) => "bool",
        serde_json::Value::Null => "error",
    }
}

/// `encode[x]`: a value's JSON text, by the one rule every type follows.
pub fn encode<T: ToJson + ?Sized>(x: &T) -> String {
    x.to_json().to_string()
}

/// The refusal a JSON value that is no object is given, in the words the
/// interpreter gives the value it parsed to (a list of numbers is a tensor
/// there): the table's, naming the forms (`form`), or — for a list whose
/// kind no item says (an empty one, one starting with `null`) — the words
/// of reading one as a map.
fn not_a_map(name: &str, form: &str, rest: &str, v: &serde_json::Value) -> String {
    use serde_json::Value;
    let got = match v {
        Value::Number(n) if n.is_i64() || n.is_u64() => "an int",
        Value::Number(_) => "a number",
        _ if not_finite(v).is_some() => "a number",
        Value::String(_) => "text",
        Value::Bool(_) => "a bool",
        Value::Object(_) => "a map",
        Value::Array(items) if !items.is_empty() && items.iter().all(|i| i.is_number()) => "numbers",
        Value::Array(items) => match items.first() {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => "a list of ints",
            Some(Value::Number(_)) => "a list of numbers",
            Some(Value::String(_)) => "a list of text",
            Some(Value::Bool(_)) => "a list of bools",
            Some(Value::Object(_)) => "a list of maps",
            Some(Value::Array(inner)) => match inner.first() {
                Some(Value::Number(_)) => "a list of tensors",
                Some(Value::Null) | None => return "expected a map, got array".to_string(),
                Some(_) => "a list",
            },
            _ => return "expected a map, got array".to_string(),
        },
        Value::Null => "null",
    };
    format!("{}[] takes {}, got {}{}", name, form, got, rest)
}

/// `keys[j]` of a parsed JSON object, in order.
pub fn keys(j: &serde_json::Value) -> Result<Vec<String>, String> {
    match j {
        serde_json::Value::Object(m) if not_finite(j).is_none() => Ok(m.keys().cloned().collect()),
        other => Err(not_a_map("keys", "a map", "", other)),
    }
}

/// `values[j]` of a parsed JSON object, in its keys' order.
pub fn values(j: &serde_json::Value) -> Result<Vec<serde_json::Value>, String> {
    match j {
        serde_json::Value::Object(m) if not_finite(j).is_none() => Ok(m.values().cloned().collect()),
        other => Err(not_a_map("values", "a map", "", other)),
    }
}

/// `key in j` of a parsed JSON object.
pub fn has(j: &serde_json::Value, key: &str) -> Result<bool, String> {
    match j {
        serde_json::Value::Object(m) if not_finite(j).is_none() => Ok(m.contains_key(key)),
        other => Err(not_a_map("has", "a map and text", " and text", other)),
    }
}

/// How a float encodes: JSON has no NaN or infinity, so those encode as
/// `null`, as serde writes them; anything else is the number.
pub fn float_to_json(f: f64) -> serde_json::Value {
    if f.is_finite() { serde_json::json!(f) } else { serde_json::Value::Null }
}

/// How a tensor encodes: a list, whole numbers as ints (a tensor holds
/// floats, but `[1, 2, 3]` must come back as `[1,2,3]`), the rest as
/// floats, non-finite cells as `null`. A whole number an int holds is one:
/// 2^63, past them, had been written as 2^63 - 1, the int `as` saturates
/// to (the reference of crow check --self).
pub fn tensor_to_json(t: &crate::tensor::CrowTensor) -> serde_json::Value {
    if t.ndim() >= 2 {
        // a matrix is a list of its rows
        return serde_json::Value::Array(t.rows().iter().map(tensor_to_json).collect());
    }
    serde_json::Value::Array(
        t.to_vec()
            .iter()
            .map(|&f| crate::display::whole(f).map_or_else(|| float_to_json(f), |n| serde_json::json!(n)))
            .collect(),
    )
}

/// What `encode[]` writes for a typed value: one rule for every type the
/// compiled program keeps natively, so a tensor inside a map is a list
/// there too, never its internal form.
pub trait ToJson {
    fn to_json(&self) -> serde_json::Value;
}

impl ToJson for i64 {
    fn to_json(&self) -> serde_json::Value { serde_json::json!(*self) }
}
impl ToJson for f64 {
    fn to_json(&self) -> serde_json::Value { float_to_json(*self) }
}
impl ToJson for crate::moments::Moment {
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::String(self.to_string())
    }
}
impl ToJson for bool {
    fn to_json(&self) -> serde_json::Value { serde_json::json!(*self) }
}
impl ToJson for String {
    fn to_json(&self) -> serde_json::Value { serde_json::json!(self) }
}
impl ToJson for str {
    fn to_json(&self) -> serde_json::Value { serde_json::json!(self) }
}
/// A parsed value encodes as the interpreter's value of it does: a list of
/// numbers is a tensor there, whose whole numbers encode as ints (the
/// compiled program had written `[1,2.0]` back where the interpreter wrote
/// `[1,2]`).
/// A value borrowed encodes as the value: an item a loop walks by
/// reference — a map's key, a matrix's row, a list's record — is encoded as
/// itself, as `CrowDisplay for &T` shows one (`encode[k]` of `for k in
/// keys[m]` had not built compiled: pie's nn.safetensors writing a file's
/// metadata; parity 524).
impl<T: ToJson + ?Sized> ToJson for &T {
    fn to_json(&self) -> serde_json::Value {
        (**self).to_json()
    }
}
impl ToJson for serde_json::Value {
    fn to_json(&self) -> serde_json::Value {
        use serde_json::Value;
        match self {
            _ if not_finite(self).is_some() => Value::Null,
            Value::Array(items) if !items.is_empty() && items.iter().all(is_number) => {
                Value::Array(items.iter().map(|i| if not_finite(i).is_some() { Value::Null } else { whole_or_float(i) }).collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(|i| i.to_json()).collect()),
            Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
            other => other.clone(),
        }
    }
}
impl ToJson for crate::tensor::CrowTensor {
    fn to_json(&self) -> serde_json::Value { tensor_to_json(self) }
}
/// A frame answers as its records (`frame::records`, the one form `json[frame]`
/// answers with), in a list as alone: `json[[f, g]]` is an array of each
/// frame's records (it had not built compiled, and stopped interpreted —
/// crow check --self, the routes family).
impl ToJson for crate::frame::CrowFrame {
    fn to_json(&self) -> serde_json::Value { crate::frame::records(self) }
}
/// A frame's column answers as the list of its cells, each as the records
/// write it (a missing cell `null`), as the interpreter's column, a list,
/// encodes: a map of a frame's columns had not built compiled (finchdash's
/// charts, `encode[map[s = b.et_secs, …]]`).
impl ToJson for crate::frame::CrowColumn {
    fn to_json(&self) -> serde_json::Value {
        use crate::frame::Column;
        use serde_json::Value;
        let cells = (0..self.len())
            .map(|r| {
                if !self.valid[r] {
                    return Value::Null;
                }
                match self.data.as_ref() {
                    Column::Int(v) => Value::from(v[r]),
                    Column::Float(v) => float_to_json(v[r]),
                    Column::Bool(v) => Value::Bool(v[r]),
                    Column::Str(v) => Value::String(v[r].to_string()),
                    Column::DateTime(ms, offsets) => Value::String(crate::frame::format_datetime(ms[r], offsets[r])),
                    Column::Vectors(w, v) => Value::Array(v[r * w..(r + 1) * w].iter().map(|x| float_to_json(*x)).collect()),
                }
            })
            .collect();
        Value::Array(cells)
    }
}
impl<T: ToJson> ToJson for Vec<T> {
    fn to_json(&self) -> serde_json::Value { serde_json::Value::Array(self.iter().map(|v| v.to_json()).collect()) }
}
/// A recursive link: the record it holds, or the empty sentinel `0`.
impl<T: ToJson> ToJson for Option<crate::link::Link<T>> {
    fn to_json(&self) -> serde_json::Value {
        match self {
            Some(r) => r.to_json(),
            None => serde_json::json!(0),
        }
    }
}
// (a map keyed by ints encodes its keys as text: JSON's objects have no
// other kind; the spec, Maps)
impl<K: std::fmt::Display, T: ToJson> ToJson for std::collections::BTreeMap<K, T> {
    fn to_json(&self) -> serde_json::Value {
        serde_json::Value::Object(self.iter().map(|(k, v)| (k.to_string(), v.to_json())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_and_tensors_encode_whole_numbers_bare_and_non_finite_as_null() {
        assert_eq!(float_to_json(2.5).to_string(), "2.5");
        assert_eq!(float_to_json(f64::NAN).to_string(), "null");
        assert_eq!(float_to_json(f64::INFINITY).to_string(), "null");
        let t = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.5, f64::NAN], vec![3]);
        assert_eq!(tensor_to_json(&t).to_string(), "[1,2.5,null]");
        let m = crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]);
        assert_eq!(tensor_to_json(&m).to_string(), "[[1,2],[3,4]]");
        let mut map = std::collections::BTreeMap::new();
        map.insert("xs".to_string(), crate::tensor::CrowTensor::from_vec(vec![1.0, 2.0], vec![2]));
        assert_eq!(map.to_json().to_string(), "{\"xs\":[1,2]}");
        assert_eq!(vec!["a".to_string()].to_json().to_string(), "[\"a\"]");
        // (whole numbers past an int's are floats: 2^63 had been 2^63 - 1)
        let edge = crate::tensor::CrowTensor::from_vec(vec![9_223_372_036_854_775_808.0, -9_223_372_036_854_775_808.0, 1e300], vec![3]);
        assert_eq!(tensor_to_json(&edge).to_string(), "[9.223372036854776e+18,-9223372036854775808,1e+300]");
    }

    #[test]
    fn len_counts_items_keys_and_characters() {
        assert_eq!(len(&serde_json::json!([1, 2, 3])), 3);
        assert_eq!(len(&serde_json::json!({"a": 1, "b": 2})), 2);
        assert_eq!(len(&serde_json::json!("héllo")), 5);
        assert_eq!(len(&serde_json::json!(7)), 0);
        assert_eq!(len(&serde_json::Value::Null), 0);
    }

    /// A list of parsed numbers encodes a float of 2^63 as that number: read
    /// as an int it had been written one less
    #[test]
    fn a_parsed_float_past_the_ints_is_encoded_as_it_is() {
        let v: serde_json::Value = serde_json::from_str("[9223372036854775808.0, 2.0, 2.5]").unwrap();
        assert_eq!(v.to_json().to_string(), "[9.223372036854776e+18,2,2.5]");
        // and a moment is read of a number a moment holds
        let far: serde_json::Value = serde_json::from_str("1e300").unwrap();
        assert!(read_moment(&far, "").is_err());
        assert_eq!(read_moment(&serde_json::json!(1.5), "").unwrap().ms, 1500);
    }
}

/// What a parsed value holds, as the stop that reads it as another kind
/// names it.
fn holds(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => format!("text '{}'", s),
        serde_json::Value::Number(n) => format!("a number {}", n),
        _ if not_finite(v).is_some() => format!("a number {}", not_finite(v).unwrap_or(f64::NAN)),
        serde_json::Value::Bool(b) => format!("a bool {}", b),
        serde_json::Value::Array(_) => "a list".to_string(),
        serde_json::Value::Object(_) => "a map".to_string(),
        serde_json::Value::Null => "nothing".to_string(),
    }
}

/// The stop's words: what the value holds, what the program reads, and
/// the read that asked (`a position in xs at line 3`).
fn not_read(v: &serde_json::Value, what: &str, how: &str) -> String {
    let asked = if how.is_empty() { String::new() } else { format!(" ({})", how) };
    format!("a parsed value holds {} where the program reads {}{}", holds(v), what, asked)
}

/// A parsed value read as an int, where its use takes one (a position, a
/// row that takes an int): a whole number, a number with nothing after
/// the point, or text that reads as one; anything else stops with what it
/// holds and the read that asked. (`__read_int`; spec, JSON.)
/// A call by name's argument (`apply[f, args]`): the parsed value's field
/// of the parameter's name, read as the parameter's kind; an error of
/// kind `call` where it is missing, or of another kind.
fn arg_of<'a>(args: &'a serde_json::Value, name: &str, f: &str) -> Result<&'a serde_json::Value, String> {
    match args.get(name) {
        Some(v) => Ok(v),
        None => Err(format!("{}[] takes an argument named '{}', which the call lacks", f, name)),
    }
}

pub fn arg_int(args: &serde_json::Value, name: &str, f: &str) -> Result<i64, String> {
    read_int(arg_of(args, name, f)?, &format!("{}[]'s '{}'", f, name))
}

pub fn arg_float(args: &serde_json::Value, name: &str, f: &str) -> Result<f64, String> {
    read_float(arg_of(args, name, f)?, &format!("{}[]'s '{}'", f, name))
}

pub fn arg_str(args: &serde_json::Value, name: &str, f: &str) -> Result<String, String> {
    read_str(arg_of(args, name, f)?, &format!("{}[]'s '{}'", f, name))
}

pub fn arg_bool(args: &serde_json::Value, name: &str, f: &str) -> Result<bool, String> {
    read_bool(arg_of(args, name, f)?, &format!("{}[]'s '{}'", f, name))
}

pub fn arg_json(args: &serde_json::Value, name: &str, f: &str) -> Result<serde_json::Value, String> {
    arg_of(args, name, f).map(|v| v.clone())
}

/// A text as one that can fail, which never does: the branches of a
/// dispatch answer one kind.
pub fn ok_text(s: &str) -> Result<String, String> {
    Ok(s.to_string())
}

pub fn read_int(v: &serde_json::Value, how: &str) -> Result<i64, String> {
    if let Some(n) = v.as_i64() {
        return Ok(n);
    }
    if let Some(x) = v.as_f64() {
        if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
            return Ok(x as i64);
        }
    }
    if let Some(n) = v.as_str().and_then(|s| s.trim().parse::<i64>().ok()) {
        return Ok(n);
    }
    Err(not_read(v, "an int", how))
}

/// A parsed value read as a number, where its use meets one (arithmetic,
/// an order, a variable holding numbers): a number, or text that reads
/// as one; else the stop. (`__read_float`.)
pub fn read_float(v: &serde_json::Value, how: &str) -> Result<f64, String> {
    // a whole number a float would not hold exactly stops rather than lose
    // digits, as a frame's column of them does at its load (spec, JSON)
    let whole = v.as_i64().map(|n| n.unsigned_abs()).or_else(|| v.as_u64()).or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()).map(|n| n.unsigned_abs()));
    if whole.is_some_and(|n| n > 1u64 << 53) {
        return Err(format!("{}: a float holds a whole number exactly only up to 2^53 — int[…] reads it as it is", not_read(v, "a number", how)));
    }
    if let Some(x) = v.as_f64().or_else(|| not_finite(v)) {
        return Ok(x);
    }
    if let Some(x) = v.as_str().and_then(|s| s.trim().parse::<f64>().ok()) {
        return Ok(x);
    }
    Err(not_read(v, "a number", how))
}

/// A parsed number as a list of them walks and encodes it: a whole number
/// as it is (it had been read through a float, and one past 2^53 lost its
/// last digits), a float with nothing after the point as an int.
fn whole_or_float(n: &serde_json::Value) -> serde_json::Value {
    if n.is_i64() || n.is_u64() || not_finite(n).is_some() {
        return n.clone();
    }
    let f = n.as_f64().unwrap_or(0.0);
    crate::display::whole(f).map_or_else(|| float_to_json(f), |n| serde_json::json!(n))
}

/// A parsed value read as text, where its use takes text: text itself, a
/// number or a bool as `str[…]` shows it; a list or a map stops.
/// (`__read_str`.)
pub fn read_str(v: &serde_json::Value, how: &str) -> Result<String, String> {
    match v {
        serde_json::Value::String(s) => Ok(s.clone()),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        serde_json::Value::Bool(b) => Ok(b.to_string()),
        _ => not_finite(v).map(|f| f.to_string()).ok_or_else(|| not_read(v, "text", how)),
    }
}

/// A parsed value read as a bool, where the program decides on it,
/// negates it or joins it with and/or: a bool, nothing else.
/// (`__read_bool`.)
pub fn read_bool(v: &serde_json::Value, how: &str) -> Result<bool, String> {
    match v {
        serde_json::Value::Bool(b) => Ok(*b),
        _ => Err(not_read(v, "a bool", how)),
    }
}

/// A parsed value read as a moment, where it meets one: ISO 8601 text, or
/// a number of seconds no further from 1970 than a moment lies; else the
/// stop. (`__read_moment`.)
pub fn read_moment(v: &serde_json::Value, how: &str) -> Result<crate::moments::Moment, String> {
    match v {
        serde_json::Value::String(s) => crate::moments::Moment::parse(s).map_err(|_| not_read(v, "a moment", how)),
        serde_json::Value::Number(n) => n.as_f64().and_then(|s| crate::moments::moment_of_seconds(s).ok()).ok_or_else(|| not_read(v, "a moment", how)),
        _ => Err(not_read(v, "a moment", how)),
    }
}

#[cfg(test)]
mod read_tests {
    /// A parsed value that is no moment stops where one is read: a day its
    /// month lacks (it had been one of the next month's), and seconds past
    /// the moments a moment holds (they had been the last one)
    #[test]
    fn a_parsed_moment_is_one_there_is() {
        let read = |j: &str| super::read_moment(&serde_json::from_str(j).unwrap(), "").map(|t| t.to_string());
        assert_eq!(read("\"2026-02-28T10:00:00-05:00\""), Ok("2026-02-28T10:00:00-05:00".to_string()));
        assert_eq!(read("1700000000"), Ok("2023-11-14T22:13:20Z".to_string()));
        assert_eq!(read("\"2026-02-29\"").unwrap_err(), "a parsed value holds text '2026-02-29' where the program reads a moment");
        for far in ["1e300", "8640000000001", "-8640000000001"] {
            assert!(read(far).unwrap_err().ends_with("where the program reads a moment"), "{}", far);
        }
    }

    /// NaN and the infinities held as parsed values are the floats they are
    /// to every reader, and `null` encoded, as floats alone are (a cell of a
    /// column whose kind nothing told had been `null` itself)
    #[test]
    fn a_float_json_has_no_number_for_is_held_as_the_float_it_is() {
        use crate::display::CrowDisplay;
        for (f, shown) in [(f64::NAN, "NaN"), (f64::INFINITY, "inf"), (f64::NEG_INFINITY, "-inf")] {
            let v = of_float(f);
            assert!(!v.is_null());
            assert_eq!((v.crow_fmt(), v.crow_repr(), read_str(&v, "")), (shown.to_string(), shown.to_string(), Ok(shown.to_string())));
            assert_eq!(read_float(&v, "").unwrap().to_bits(), f.to_bits());
            assert_eq!((type_word(&v), len(&v), encode(&v), encode(&vec![v.clone()])), ("float", 0, "null".to_string(), "[null]".to_string()));
            assert_eq!(read_int(&v, "a position").unwrap_err(), format!("a parsed value holds a number {} where the program reads an int (a position)", shown));
            assert!(keys(&v).unwrap_err().ends_with("got a number"), "{:?}", keys(&v));
            assert!(crate::core::len_json(&v).unwrap_err().ends_with("got a number"));
            assert_eq!(crate::cell::float_of(&crate::cell::Cell::from(v.clone())).unwrap().to_bits(), f.to_bits());
            // equal to itself where the float is, and beside a number, in order
            assert_eq!(crate::mask::json_pair(crate::mask::Cmp::Eq, &v, &v), Ok(f == f));
            assert_eq!(crate::mask::same(&serde_json::json!([v]), &serde_json::json!([v])), f == f);
            assert_eq!(crate::mask::json_holds(crate::mask::Cmp::Gt, &v, crate::mask::Cell::Number(1.0)), Ok(f > 1.0));
        }
        // a vector's numbers as a tensor of them encodes
        assert_eq!(encode(&serde_json::json!([of_float(f64::NAN), 1.0, 2.5])), "[null,1,2.5]");
        // (text from outside cannot write one: it had passed as a number that
        // is neither too large nor too small)
        for text in [r#"{"\u0000float": "NaN"}"#, r#"{"qty": [{"\u0000float": "inf"}]}"#] {
            assert!(parse(text).is_err_and(|e| e.starts_with("invalid JSON: ")), "{}", text);
        }
        assert!(parse(r#"{"\u0000float": "NaN", "b": 1}"#).is_ok_and(|v| not_finite(&v).is_none()));
        assert_eq!(of_float(2.5), serde_json::json!(2.5));
        assert_eq!(not_finite(&serde_json::json!({"float": "NaN"})), None);
    }

    /// A parsed whole number past 2^53 is walked, encoded and read as an int
    /// as it is; read as a float it stops rather than lose its last digits
    #[test]
    fn a_parsed_whole_number_past_two_to_the_53_keeps_its_digits() {
        let v: serde_json::Value = serde_json::from_str("[9007199254740993, 1, 2.0, 2.5]").unwrap();
        let walked = items(&v).unwrap();
        assert_eq!(walked[0].as_i64(), Some(9007199254740993));
        assert_eq!(walked[2].as_i64(), Some(2));
        assert_eq!(walked[3].as_f64(), Some(2.5));
        assert_eq!(v.to_json().to_string(), "[9007199254740993,1,2,2.5]");
        assert_eq!(read_int(&walked[0], "").unwrap(), 9007199254740993);
        assert!(read_float(&walked[0], "met in add").unwrap_err().contains("2^53"));
        assert_eq!(read_float(&walked[1], "").unwrap(), 1.0);
        let big: serde_json::Value = serde_json::from_str("18446744073709551615").unwrap();
        assert!(read_int(&big, "").is_err());
        // one past i64 within u64 is an int, shown and read with every digit
        assert_eq!(type_word(&big), "int");
        assert_eq!(crate::int::int_of(&crate::cell::Cell::from(big.clone())).map(|n| n.to_string()), Ok("18446744073709551615".to_string()));
        assert_eq!(crate::display::CrowDisplay::crow_fmt(&big), "18446744073709551615");
    }

    use super::*;

    /// Each read takes what its kind can hold and stops on the rest, naming
    /// what the value holds and the read that asked.
    #[test]
    fn a_parsed_value_is_read_as_its_use_implies_or_stops_naming_both() {
        let j: serde_json::Value = serde_json::from_str(r#"{"i": 1, "f": 2.0, "x": 2.5, "s": "7", "k": "b", "flag": true, "t": "2026-07-14T09:30:00Z", "l": [1]}"#).unwrap_or(serde_json::Value::Null);
        assert_eq!(read_int(&j["i"], "a position in xs at line 3"), Ok(1));
        assert_eq!(read_int(&j["f"], ""), Ok(2));
        assert_eq!(read_int(&j["s"], ""), Ok(7));
        assert_eq!(read_int(&j["x"], "a position in xs at line 3"), Err("a parsed value holds a number 2.5 where the program reads an int (a position in xs at line 3)".to_string()));
        assert_eq!(read_float(&j["i"], ""), Ok(1.0));
        assert_eq!(read_float(&j["s"], ""), Ok(7.0));
        assert_eq!(read_float(&j["k"], "met in add at line 4"), Err("a parsed value holds text 'b' where the program reads a number (met in add at line 4)".to_string()));
        assert_eq!(read_str(&j["k"], ""), Ok("b".to_string()));
        assert_eq!(read_str(&j["i"], ""), Ok("1".to_string()));
        assert_eq!(read_str(&j["l"], "handed to upper at line 5"), Err("a parsed value holds a list where the program reads text (handed to upper at line 5)".to_string()));
        assert_eq!(read_bool(&j["flag"], ""), Ok(true));
        assert_eq!(read_bool(&j["i"], "decided on at line 6"), Err("a parsed value holds a number 1 where the program reads a bool (decided on at line 6)".to_string()));
        assert!(read_moment(&j["t"], "").is_ok());
        assert_eq!(read_moment(&j["k"], "met in eq at line 7"), Err("a parsed value holds text 'b' where the program reads a moment (met in eq at line 7)".to_string()));
    }
}
