//! A route's request body, read within the app's limit, and its form: an
//! urlencoded body's fields, or a multipart body's fields and files — each
//! file copied under `.crow/uploads/` for the handler to read, and removed
//! once the handler has answered (spec, Core (Server)). The limit is the one
//! a page's uploads keep: 10 MB, or `serve[…, uploads = N]` megabytes.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// The most a request's body may hold, in bytes.
static LIMIT: AtomicU64 = AtomicU64::new(10 * 1024 * 1024);

/// `serve[…, uploads = N]`: N megabytes at most in a request's body.
pub fn configure_uploads(megabytes: i64) {
    if megabytes > 0 {
        LIMIT.store(megabytes as u64 * 1024 * 1024, Ordering::Relaxed);
    }
}

/// The most a request's body may hold, in bytes.
pub fn limit() -> usize {
    LIMIT.load(Ordering::Relaxed) as usize
}

/// Where a request's files are kept while its handler runs: the directory a
/// page's uploads use, which ignores itself in version control.
fn dir() -> Result<std::path::PathBuf, String> {
    let dir = std::path::PathBuf::from(".crow/uploads");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot keep an upload in {}: {}", dir.display(), e))?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(&ignore, "*\n");
    }
    Ok(dir)
}

/// A file's copy, under a name of its own: the original's extension kept,
/// nothing of its name that could reach another directory.
fn keep(name: &str, data: &[u8]) -> Result<String, String> {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let ext: String = std::path::Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect())
        .unwrap_or_default();
    let file = format!("r{}-{:x}-{}{}{}", std::process::id(), nanos, N.fetch_add(1, Ordering::Relaxed), if ext.is_empty() { "" } else { "." }, ext);
    let path = dir()?.join(file);
    std::fs::write(&path, data).map_err(|e| format!("cannot keep an upload: {}", e))?;
    Ok(path.display().to_string())
}

/// A form's fields and files, by its body's media type: an urlencoded
/// body's fields; a multipart body's text fields and its files, each a map
/// of its `field`, `name`, `type`, `size` and `path`. Another body has none.
pub async fn form_of(content_type: &str, body: &bytes::Bytes) -> Result<(BTreeMap<String, String>, Vec<BTreeMap<String, String>>), String> {
    let media = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if media == "application/x-www-form-urlencoded" {
        return Ok((crate::core::CrowRequest::parse_query_string(&String::from_utf8_lossy(body)), Vec::new()));
    }
    if media != "multipart/form-data" {
        return Ok((BTreeMap::new(), Vec::new()));
    }
    let boundary = multer::parse_boundary(content_type).map_err(|e| format!("a multipart body: {}", e))?;
    let whole = body.clone();
    let stream = futures_util::stream::once(async move { Ok::<bytes::Bytes, std::io::Error>(whole) });
    let mut parts = multer::Multipart::new(stream, boundary);
    let (mut form, mut files) = (BTreeMap::new(), Vec::new());
    // (a body that breaks off, or a client that goes, takes the files kept
    // so far with it)
    let mut kept = Kept::default();
    while let Some(field) = parts.next_field().await.map_err(|e| format!("a multipart body: {}", e))? {
        let name = field.name().unwrap_or("").to_string();
        match field.file_name().map(str::to_string) {
            Some(file_name) => {
                let media = field.content_type().map(|m| m.to_string()).unwrap_or_else(|| "application/octet-stream".to_string());
                let data = field.bytes().await.map_err(|e| format!("a multipart body: {}", e))?;
                let path = keep(&file_name, &data)?;
                kept.0.push(path.clone());
                files.push(BTreeMap::from([
                    ("field".to_string(), name),
                    ("name".to_string(), file_name),
                    ("type".to_string(), media),
                    ("size".to_string(), data.len().to_string()),
                    ("path".to_string(), path),
                ]));
            }
            None => {
                let text = field.text().await.map_err(|e| format!("a multipart body: {}", e))?;
                form.insert(name, text);
            }
        }
    }
    // the request's now, and its handler's while it runs
    kept.0.clear();
    Ok((form, files))
}

/// A request's files while they are held: removed when this is dropped,
/// however the request ends — once its handler has answered (a handler
/// that keeps one copies it: `cp[f.path, …]`), and as well when its body
/// did not parse or its client left before the answer.
#[derive(Default)]
pub struct Kept(Vec<String>);

impl Kept {
    /// The files a request's form carried.
    pub fn of(files: &[BTreeMap<String, String>]) -> Kept {
        Kept(files.iter().filter_map(|f| f.get("path").cloned()).collect())
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kept uploads that hold `mark`.
    fn kept_holding(mark: &str) -> usize {
        let Ok(dir) = std::fs::read_dir(".crow/uploads") else { return 0 };
        dir.flatten().filter(|f| std::fs::read_to_string(f.path()).is_ok_and(|t| t == mark)).count()
    }

    /// A multipart body that breaks off after its first file is refused, and
    /// the file kept for it goes: it had stayed under `.crow/uploads`, which
    /// anyone could fill with bodies cut short.
    #[tokio::test]
    async fn a_body_that_breaks_off_leaves_no_file() {
        let mark = format!("first file of {}", std::process::id());
        let part = |name: &str, text: &str| format!("--B\r\nContent-Disposition: form-data; name=\"f\"; filename=\"{}\"\r\n\r\n{}", name, text);
        let whole = format!("{}\r\n{}\r\n--B--\r\n", part("a.txt", &mark), part("b.txt", "second"));
        let cut = format!("{}\r\n{}", part("a.txt", &mark), part("b.txt", "sec"));
        let (_, files) = form_of("multipart/form-data; boundary=B", &whole.into()).await.unwrap();
        assert_eq!((files.len(), kept_holding(&mark)), (2, 1));
        drop(Kept::of(&files));
        assert_eq!(kept_holding(&mark), 0);
        let refused = form_of("multipart/form-data; boundary=B", &cut.into()).await.unwrap_err();
        assert!(refused.starts_with("a multipart body: "), "{}", refused);
        assert_eq!(kept_holding(&mark), 0, "the first file stayed");
    }
}
