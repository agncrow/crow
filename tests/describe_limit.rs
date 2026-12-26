//! What a build asks a database about its statements ends (docs/usage.md,
//! `CROW_DESCRIBE_SECONDS`): against a ClickHouse of the test's own, a
//! server that does not say what a statement answers is told to stop, and
//! the statement is typed from what it answered last, as the build says;
//! a build that is killed leaves nothing running on the server; its
//! password stands on no command line; and what the driver logs as it
//! connects is no part of the answer.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the server was asked, and what it does with a DESCRIBE.
#[derive(Default)]
struct Server {
    /// A DESCRIBE is answered only once it is killed
    stuck: Mutex<bool>,
    /// The query a dead process of this machine left, as its id names it
    left: Mutex<Option<u32>>,
    described: Mutex<Vec<String>>,
    killed: Mutex<Vec<String>>,
}

fn serve(stream: std::net::TcpStream, server: Arc<Server>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut out = stream;
    loop {
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 {
            return;
        }
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0u8; length];
        let _ = reader.read_exact(&mut body);
        let id = first.split("query_id=").nth(1).unwrap_or("").split(['&', ' ']).next().unwrap_or("").to_string();
        let sql = String::from_utf8_lossy(&body).to_string();
        let answer: Vec<u8> = if sql.starts_with("DESCRIBE TABLE view(") {
            assert!(first.contains("&max_execution_time=") && first.contains("&readonly=2&cancel_http_readonly_queries_on_client_close=1"), "its bounds: {}", first);
            server.described.lock().unwrap().push(id.clone());
            let by = Instant::now() + Duration::from_secs(60);
            while *server.stuck.lock().unwrap() && Instant::now() < by && !server.killed.lock().unwrap().contains(&id) {
                std::thread::sleep(Duration::from_millis(20));
            }
            b"n\tUInt64\t\t\t\t\t\n".to_vec()
        } else if let Some(rest) = sql.strip_prefix("KILL QUERY WHERE query_id = '") {
            server.killed.lock().unwrap().push(rest.split('\'').next().unwrap_or("").to_string());
            Vec::new()
        } else if let (Some(rest), Some(pid)) = (sql.strip_prefix("SELECT DISTINCT query_id FROM system.processes WHERE query_id LIKE 'crow-"), *server.left.lock().unwrap()) {
            format!("crow-{}-{}-0a0b0c0d\n", rest.split("-%").next().unwrap_or(""), pid).into_bytes()
        } else if sql.starts_with("SELECT 1") {
            b"1\n".to_vec()
        } else {
            Vec::new()
        };
        let _ = write!(out, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: Keep-Alive\r\nKeep-Alive: timeout=30\r\n\r\n", answer.len());
        let _ = out.write_all(&answer);
        let _ = out.flush();
    }
}

#[test]
fn a_build_asks_a_database_for_no_longer_than_it_waits() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Arc::new(Server::default());
    {
        let server = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let s = server.clone();
                std::thread::spawn(move || serve(stream, s));
            }
        });
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/crow_describe_limit_app");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.co"), format!("use db\n\nch = connect['clickhouse://ada:hunter2@127.0.0.1:{}/default']\nrows = query[ch, 'SELECT n FROM t']\nlog[rows.n[0] + 1]\n", port)).unwrap();
    std::fs::write(dir.join("crowfile"), "name = 'limit'\n").unwrap();
    let build = |seconds: &str| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_crow"));
        c.args(["build", "--ir", "main.co"]).current_dir(&dir).env_remove("CROW_NO_DESCRIBE").env("CROW_DESCRIBE_SECONDS", seconds).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    };
    // answered at once, after a line of the driver's own: a dead run's
    // query is swept, and the statement is typed all the same
    let mut ended = Command::new("true").spawn().unwrap();
    *server.left.lock().unwrap() = Some(ended.id());
    ended.wait().unwrap();
    let out = build("30").output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success() && !said.contains("note:"), "{}", said);
    assert_eq!(server.described.lock().unwrap().len(), 1, "asked once");
    *server.left.lock().unwrap() = None;

    // not answered: told to stop, by the statement's id, and typed from
    // what it answered before
    *server.stuck.lock().unwrap() = true;
    let out = build("1").output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "{}", said);
    assert!(said.contains("are typed from .crow/schema — no database answered (ch: it had not said after 6 s what this statement answers, and was told to stop)"), "{}", said);
    let asked = server.described.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "each build asks once");
    assert!(server.killed.lock().unwrap().contains(&asked[1]), "{:?} is killed: {:?}", asked[1], server.killed.lock().unwrap());

    // the build is killed while it waits: the question goes with it
    let mut child = build("600").spawn().unwrap();
    let by = Instant::now() + Duration::from_secs(60);
    while server.described.lock().unwrap().len() < 3 {
        assert!(Instant::now() < by, "the server is asked");
        std::thread::sleep(Duration::from_millis(20));
    }
    let running = Command::new("ps").args(["-axww", "-o", "command"]).output().unwrap();
    let running = String::from_utf8_lossy(&running.stdout).to_string();
    assert!(running.contains(" db describe - SELECT n FROM t") && !running.contains("hunter2"), "a password is on no command line");
    child.kill().unwrap();
    child.wait().unwrap();
    let id = server.described.lock().unwrap()[2].clone();
    let by = Instant::now() + Duration::from_secs(20);
    while !server.killed.lock().unwrap().contains(&id) {
        assert!(Instant::now() < by, "{} outlived the build: {:?}", id, server.killed.lock().unwrap());
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
