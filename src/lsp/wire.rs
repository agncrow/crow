/// What the protocol spells its own way: a column, which it counts in
/// UTF-16 units (an emoji is two) and the compiler in characters, and a
/// file, which it names by a percent-encoded URI. The server reads each as
/// it arrives and writes each as it leaves; everything between is in the
/// compiler's own terms.
use lsp_types::{Position, Range, Uri};
use std::path::{Path, PathBuf};

fn line_of(text: &str, line: u32) -> &str {
    text.lines().nth(line as usize).unwrap_or("")
}

/// A place the client names, its column in characters.
pub fn read(text: &str, at: Position) -> Position {
    let mut units = 0;
    let before = line_of(text, at.line).chars().take_while(|c| {
        units += c.len_utf16() as u32;
        units <= at.character
    });
    Position { line: at.line, character: before.count() as u32 }
}

/// A place in a document as the client reads it, its column in UTF-16
/// units. Counted in characters, a rename past an emoji had put its text a
/// column short (`log['🙂', price]` became `log['🙂'costce]`).
pub fn told(text: &str, at: Position) -> Position {
    let units = line_of(text, at.line).chars().take(at.character as usize).map(|c| c.len_utf16() as u32).sum();
    Position { line: at.line, character: units }
}

pub fn told_range(text: &str, r: Range) -> Range {
    Range { start: told(text, r.start), end: told(text, r.end) }
}

/// The file a document's URI names. Read as it is spelled, `My%20Projects`
/// had been a folder there is none of: every part a document in it used was
/// "no module".
pub fn path_of(uri: &Uri) -> PathBuf {
    let text = uri.path().as_str().as_bytes();
    let hex = |k: usize| text.get(k).and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        match (text[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    PathBuf::from(String::from_utf8_lossy(&out).into_owned())
}

/// A file's URI.
pub fn uri_of(path: &Path) -> Option<Uri> {
    let mut out = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_is_read_and_told_past_an_emoji() {
        let text = "x = 1\nlog['🙂', é, x]\r\n";
        // (the comma after the emoji's string: the 8th character, the 9th unit)
        let (chars, units) = (Position { line: 1, character: 7 }, Position { line: 1, character: 8 });
        assert_eq!((told(text, chars), read(text, units)), (units, chars));
        for line in 0..2 {
            for character in 0..line_of(text, line).chars().count() as u32 + 1 {
                let at = Position { line, character };
                assert_eq!(read(text, told(text, at)), at);
            }
        }
        // past the line's end, its end
        let end = Position { line: 0, character: 5 };
        assert_eq!((told(text, Position { line: 0, character: 99 }), read(text, Position { line: 0, character: 99 })), (end, end));
        // inside an emoji, before it
        assert_eq!(read(text, Position { line: 1, character: 6 }).character, 5);
    }

    #[test]
    fn a_files_uri_reads_back_as_the_file() {
        for path in ["/Users/me/My Projects/a%20b/проект/c#d?.co", "/tmp/plain.co"] {
            let uri = uri_of(Path::new(path)).expect("a URI");
            assert_eq!(path_of(&uri), PathBuf::from(path), "{}", uri.as_str());
        }
        // (as an editor spells it)
        assert_eq!(path_of(&"file:///My%20Projects/%D0%B0.co".parse().unwrap()), PathBuf::from("/My Projects/а.co"));
    }
}
