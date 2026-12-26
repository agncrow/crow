//! One scalar a program hands a builtin, read one way in both modes
//! (docs/bug-classes.md §4). The interpreter reads it from its value; the
//! compiled program builds it from its typed value by `Cell::from`, so a
//! number, a text, a bool or a parsed JSON value means one thing to
//! `fmt`, `int`, `float`, `fill` and `with` whichever mode runs them.

/// A number, a text, a bool — or, from a JSON value, `null` or a list or
/// an object, which no scalar builtin takes.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    /// A moment (moments.rs).
    Moment(crate::moments::Moment),
    /// JSON's `null`.
    Null,
    /// A JSON list or object: what it is, as a refusal names it.
    Other(&'static str),
}

impl From<i64> for Cell {
    fn from(n: i64) -> Self {
        Cell::Int(n)
    }
}
impl From<f64> for Cell {
    fn from(x: f64) -> Self {
        Cell::Float(x)
    }
}
impl From<bool> for Cell {
    fn from(b: bool) -> Self {
        Cell::Bool(b)
    }
}
impl From<String> for Cell {
    fn from(s: String) -> Self {
        Cell::Text(s)
    }
}
impl From<&str> for Cell {
    fn from(s: &str) -> Self {
        Cell::Text(s.to_string())
    }
}
impl From<crate::moments::Moment> for Cell {
    fn from(m: crate::moments::Moment) -> Self {
        Cell::Moment(m)
    }
}
impl From<serde_json::Value> for Cell {
    fn from(v: serde_json::Value) -> Self {
        if let Some(x) = crate::json::not_finite(&v) {
            return Cell::Float(x);
        }
        match v {
            serde_json::Value::Number(n) => match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => Cell::Int(i),
                // (a whole number past i64 within u64 is its digits, which
                // `int` reads as the growing int it is and `float` as its
                // nearest float: read through a float, `int` had answered
                // another number; Rosetta Code, JSON)
                (None, Some(u)) => Cell::Text(u.to_string()),
                _ => Cell::Float(n.as_f64().unwrap_or(f64::NAN)),
            },
            serde_json::Value::String(s) => Cell::Text(s),
            serde_json::Value::Bool(b) => Cell::Bool(b),
            serde_json::Value::Null => Cell::Null,
            serde_json::Value::Array(_) => Cell::Other("a list"),
            serde_json::Value::Object(_) => Cell::Other("a map"),
        }
    }
}

impl Cell {
    /// What the cell is, as a refusal names it.
    pub fn shown(&self) -> String {
        match self {
            Cell::Int(n) => n.to_string(),
            Cell::Float(x) => x.to_string(),
            Cell::Bool(b) => b.to_string(),
            Cell::Text(s) => format!("'{}'", s),
            Cell::Moment(m) => m.to_string(),
            Cell::Null => "null".to_string(),
            Cell::Other(what) => what.to_string(),
        }
    }

    /// The cell as text: a number as it displays, a bool as `true` or
    /// `false`, text itself.
    pub fn text(&self) -> String {
        match self {
            Cell::Text(s) => s.clone(),
            Cell::Moment(m) => m.to_string(),
            other => other.shown(),
        }
    }

    /// The kind of value it is: `a bool`, `null`.
    pub fn kind(&self) -> &'static str {
        match self {
            Cell::Int(_) => "an int",
            Cell::Float(_) => "a number",
            Cell::Bool(_) => "a bool",
            Cell::Text(_) => "text",
            Cell::Moment(_) => "a moment",
            Cell::Null => "null",
            Cell::Other(what) => what,
        }
    }
}

/// `int[x]` of text or a JSON value: the int it names, or the reason it
/// names none (an error value of kind `'parse'`). A number is cut toward
/// zero and a bool is 1 or 0, as `int` of either is.
pub fn int_of(c: &Cell) -> Result<i64, String> {
    match c {
        Cell::Int(n) => Ok(*n),
        Cell::Float(x) => Ok(*x as i64),
        Cell::Bool(b) => Ok(i64::from(*b)),
        Cell::Text(s) => s.parse::<i64>().map_err(|_| format!("cannot convert '{}' to int", s)),
        // a moment as a number: whole seconds since the epoch
        Cell::Moment(m) => Ok(m.whole_seconds()),
        other => Err(format!("cannot convert {} to int", other.shown())),
    }
}

/// `float[x]` of text or a JSON value, as `int_of` reads it.
pub fn float_of(c: &Cell) -> Result<f64, String> {
    match c {
        // a moment as a number: seconds since the epoch
        Cell::Moment(m) => Ok(m.seconds()),
        Cell::Int(n) => Ok(*n as f64),
        Cell::Float(x) => Ok(*x),
        Cell::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Cell::Text(s) => s.parse::<f64>().map_err(|_| format!("cannot convert '{}' to float", s)),
        other => Err(format!("cannot convert {} to float", other.shown())),
    }
}

/// `int[f]` of a float: cut toward zero, the largest int past its range.
pub fn int_of_float(x: f64) -> i64 {
    x as i64
}

/// `int[b]` of a bool: 1 or 0.
pub fn int_of_bool(b: bool) -> i64 {
    i64::from(b)
}

/// `int[n]` of an int: itself.
/// `int[t]` of a moment: its whole epoch seconds (`float[t]` keeps the
/// fraction); neither can fail, where `int[text]` can.
pub fn int_of_moment(m: crate::moments::Moment) -> i64 {
    m.whole_seconds()
}

/// `float[t]` of a moment: its epoch seconds, fraction and all.
pub fn float_of_moment(m: crate::moments::Moment) -> f64 {
    m.seconds()
}

pub fn int_of_int(n: i64) -> i64 {
    n
}

/// `float[n]` of an int.
pub fn float_of_int(n: i64) -> f64 {
    n as f64
}

/// `float[x]` of a float: itself.
pub fn float_of_float(x: f64) -> f64 {
    x
}

/// `float[b]` of a bool: 1.0 or 0.0.
pub fn float_of_bool(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

/// A list's items as the text `join` writes: a number as it displays (a
/// whole float as an int), a bool as `true` or `false`. A frame's column
/// has a missing cell's reason instead, as where numbers are taken.
pub trait Words {
    fn words(&self) -> Result<Vec<String>, String>;
    /// The words, lent where the list holds them already: a list of text is
    /// joined as it is (every item had been copied first, and fasta's
    /// one-character pieces made twice).
    fn lent(&self) -> Result<std::borrow::Cow<'_, [String]>, String> {
        self.words().map(std::borrow::Cow::Owned)
    }
}

/// What a reference holds is joined as the value is: a statement loop
/// lends its items (`for line in grid` walks `&Vec<String>`), and `join`
/// of one had not built, E0277 (Rosetta Code, 9 billion names of God).
impl<T: Words + ?Sized> Words for &T {
    fn words(&self) -> Result<Vec<String>, String> {
        (**self).words()
    }
    fn lent(&self) -> Result<std::borrow::Cow<'_, [String]>, String> {
        (**self).lent()
    }
}

impl Words for Vec<String> {
    fn words(&self) -> Result<Vec<String>, String> {
        Ok(self.clone())
    }
    fn lent(&self) -> Result<std::borrow::Cow<'_, [String]>, String> {
        Ok(std::borrow::Cow::Borrowed(self.as_slice()))
    }
}
impl Words for Vec<i64> {
    fn words(&self) -> Result<Vec<String>, String> {
        Ok(self.iter().map(|n| n.to_string()).collect())
    }
}
impl Words for Vec<f64> {
    fn words(&self) -> Result<Vec<String>, String> {
        Ok(self.iter().map(|x| x.to_string()).collect())
    }
}
impl Words for Vec<bool> {
    fn words(&self) -> Result<Vec<String>, String> {
        Ok(self.iter().map(|b| b.to_string()).collect())
    }
}
impl Words for crate::tensor::CrowTensor {
    fn words(&self) -> Result<Vec<String>, String> {
        Ok(self.to_vec().iter().map(|x| x.to_string()).collect())
    }
}
/// A list of cells whose kinds show as the program runs (a loaded file's,
/// read one at a time): each as the interpreter's `join` writes it, a
/// missing cell its reason, as a column's is. (The compiled program had
/// not built such a join.)
impl Words for Vec<serde_json::Value> {
    fn words(&self) -> Result<Vec<String>, String> {
        self.iter()
            .enumerate()
            .map(|(i, v)| match v {
                serde_json::Value::String(s) => Ok(s.clone()),
                serde_json::Value::Number(n) => Ok(match (n.as_i64(), n.as_u64()) {
                    (Some(k), _) => k.to_string(),
                    (None, Some(u)) => u.to_string(),
                    _ => n.as_f64().unwrap_or(f64::NAN).to_string(),
                }),
                serde_json::Value::Bool(b) => Ok(b.to_string()),
                serde_json::Value::Null => Err(crate::stops::missing_cell(i)),
                other => crate::json::not_finite(other)
                    .map(|x| x.to_string())
                    .ok_or_else(|| format!("join[] takes a list of text, and item {} is {}", i, if other.is_array() { "a list" } else { "a map" })),
            })
            .collect()
    }
}
impl Words for Vec<crate::moments::Moment> {
    fn words(&self) -> Result<Vec<String>, String> {
        Ok(self.iter().map(|m| m.to_string()).collect())
    }
}
impl Words for crate::frame::CrowColumn {
    fn words(&self) -> Result<Vec<String>, String> {
        use crate::frame::Column;
        // (a vector shows as no text, as a matrix's rows do: refused in the
        // interpreter's words, which reads the cells as a list of arrays —
        // `join[str[df.e], sep]` joins their text)
        if let Column::Vectors(..) = self.data.as_ref() {
            return Err("expected a list of numbers, text, bools or moments, got a list of array".to_string());
        }
        (0..self.len())
            .map(|i| {
                if !self.valid.get(i).copied().unwrap_or(false) {
                    return Err(crate::stops::missing_cell(i));
                }
                Ok(match self.data.as_ref() {
                    Column::Int(v) => v[i].to_string(),
                    Column::Float(v) => v[i].to_string(),
                    Column::Str(v) => v[i].to_string(),
                    Column::Bool(v) => v[i].to_string(),
                    Column::DateTime(..) | Column::Vectors(..) => self.data.fmt_cell(i, true),
                })
            })
            .collect()
    }
}

/// The words of a list, for the compiled program's `join`: lent where the
/// list holds them already.
pub fn words<T: Words + ?Sized>(items: &T) -> Result<std::borrow::Cow<'_, [String]>, String> {
    items.lent()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One reading of a scalar: text is not trimmed, a JSON bool is 1 or 0
    /// (the compiled program trimmed JSON text and refused a JSON bool).
    #[test]
    fn a_cell_converts_one_way() {
        assert_eq!(int_of(&Cell::Text(" 12 ".to_string())), Err("cannot convert ' 12 ' to int".to_string()));
        assert_eq!(int_of(&Cell::from(serde_json::json!(true))), Ok(1));
        assert_eq!(int_of(&Cell::from(serde_json::json!(2.9))), Ok(2));
        assert_eq!(float_of(&Cell::from(serde_json::json!("2.5"))), Ok(2.5));
        assert_eq!(int_of(&Cell::from(serde_json::Value::Null)), Err("cannot convert null to int".to_string()));
        assert_eq!(words(&vec![2.0, 2.5]).map(|w| w.into_owned()), Ok(vec!["2".to_string(), "2.5".to_string()]));
    }
}
