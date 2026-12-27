//! The interpreter's side of a database driver written in Crow
//! (docs/db-in-crow-design.md): `crow_db::driven` calls the driver through
//! a table of calls, and the interpreter's table calls the driver's
//! functions in a child interpreter over the program's functions — a
//! child, since the call arrives inside a builtin the interpreter is
//! evaluating. A thread without a child (a parallel loop's worker, the
//! compiler's tooling) makes one from the program the interpreter loaded.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crow_db::driven::{Calls, Failure};
use crow_runtime::frame::CrowFrame;
use crow_runtime::sys::CrowStream;

use crate::ir_interp::IrInterp;
use crate::value::{CrowValue, Value};

/// What a child interpreter is made from: the loaded program's functions.
pub struct Template {
    pub(crate) fns: HashMap<String, Arc<crate::ir::Fn>, crate::ir_interp::Names>,
    pub(crate) structs: HashMap<String, Arc<crate::ir::StructDef>>,
    pub(crate) registry: crate::modules::ModuleRegistry,
    pub(crate) file: String,
}

static TEMPLATE: Mutex<Option<Arc<Template>>> = Mutex::new(None);

/// The backends whose driver the program carries, by the functions it has.
fn backends_in(fns: &HashMap<String, Arc<crate::ir::Fn>, crate::ir_interp::Names>) -> Vec<&'static str> {
    drivers().filter(|(_, prefix)| fns.contains_key(&format!("{prefix}_query"))).map(|(backend, _)| backend).collect()
}

/// The drivers the manifest declares (crate::modules::MODULES): each
/// backend's name, and the prefix its rows' functions carry in a program
/// (`_db_clickhouse··ch`).
fn drivers() -> impl Iterator<Item = (&'static str, &'static str)> {
    static DRIVERS: std::sync::LazyLock<Vec<(&'static str, &'static str)>> = std::sync::LazyLock::new(|| {
        crate::modules::MODULES
            .iter()
            .filter_map(|m| {
                let d = m.driver.as_ref()?;
                let prefix: &'static str = Box::leak(crate::modules::driver_rows_prefix(d.backend)?.into_boxed_str());
                Some((d.backend, prefix))
            })
            .collect()
    });
    DRIVERS.iter().copied()
}

/// The interpreter loaded a program: what it carries is what a child is
/// made from, on any thread that needs one.
pub(crate) fn set_template(t: Template) {
    if backends_in(&t.fns).is_empty() {
        return;
    }
    *TEMPLATE.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(t));
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        crow_db::driven::register_maker(Arc::new(|backend: &str| {
            let t = TEMPLATE.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
            if !backends_in(&t.fns).contains(&backend) {
                return None;
            }
            let (_, prefix) = drivers().find(|(b, _)| *b == backend)?;
            let child = IrInterp::from_template(&t);
            Some(Rc::new(InterpCalls { interp: RefCell::new(child), prefix }) as Rc<dyn Calls>)
        }));
    });
}

/// The compiler's tooling (`crow db diff`, `crow db describe`) has no
/// program: a child over `use db` alone, which carries every driver.
pub(crate) fn tooling_ready() -> Result<(), String> {
    // (a program checked before it carries the drivers it uses alone)
    let every = |t: &Arc<Template>| drivers().all(|(b, _)| backends_in(&t.fns).contains(&b));
    if TEMPLATE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(every) {
        return Ok(());
    }
    let stmts = crate::build("use db\n").map_err(|e| e.to_string())?;
    let stmts = crate::lower::lower_program(&stmts)?;
    let (ctx, program) = crate::infer_and_lower(&stmts, false, "db")?;
    let mut it = IrInterp::new(&ctx.registry, "db.co");
    it.load(&program);
    Ok(())
}

/// The driver's calls, each the driver's function in the child.
struct InterpCalls {
    interp: RefCell<IrInterp>,
    prefix: &'static str,
}

impl InterpCalls {
    fn call(&self, name: &str, vals: Vec<CrowValue>) -> Result<CrowValue, Failure> {
        let mut it = self.interp.try_borrow_mut().map_err(|_| Failure::new("the driver is busy on this thread", false))?;
        let r = it.call_user(&format!("{}_{}", self.prefix, name), vals).map_err(|e| Failure::new(e, false))?;
        if r.is_error() {
            return Err(Failure::new(r.reason(), r.kind() == "sys"));
        }
        Ok(r)
    }

    fn text(s: &str) -> CrowValue {
        CrowValue::ok(Value::Str(s.to_string()))
    }
}

impl Calls for InterpCalls {
    fn open(&self, parts: &str) -> Result<CrowStream, Failure> {
        match self.call("open", vec![Self::text(parts)])?.value {
            Value::Stream(s) => Ok(s),
            other => Err(Failure::new(format!("the driver's open answered {}", other.type_name()), false)),
        }
    }

    fn check(&self, parts: &str, s: &CrowStream) -> Result<(), Failure> {
        self.call("check", vec![Self::text(parts), CrowValue::ok(Value::Stream(s.clone()))]).map(|_| ())
    }

    fn query(&self, parts: &str, s: &CrowStream, sql: &str, params: &str) -> Result<CrowFrame, Failure> {
        match self.call("query", vec![Self::text(parts), CrowValue::ok(Value::Stream(s.clone())), Self::text(sql), Self::text(params)])?.value {
            Value::Frame(f) => Ok(*f),
            other => Err(Failure::new(format!("the driver's query answered {}", other.type_name()), false)),
        }
    }

    fn exec(&self, parts: &str, s: &CrowStream, sql: &str, params: &str) -> Result<i64, Failure> {
        match self.call("exec", vec![Self::text(parts), CrowValue::ok(Value::Stream(s.clone())), Self::text(sql), Self::text(params)])?.value {
            Value::Int(n) => Ok(n),
            other => Err(Failure::new(format!("the driver's exec answered {}", other.type_name()), false)),
        }
    }

    fn insert(&self, parts: &str, s: &CrowStream, table: &str, frame: &CrowFrame) -> Result<i64, Failure> {
        match self.call("insert", vec![Self::text(parts), CrowValue::ok(Value::Stream(s.clone())), Self::text(table), CrowValue::ok(Value::Frame(Box::new(frame.clone())))])?.value {
            Value::Int(n) => Ok(n),
            other => Err(Failure::new(format!("the driver's insert answered {}", other.type_name()), false)),
        }
    }

    fn describe(&self, parts: &str, s: &CrowStream, sql: &str) -> Result<CrowFrame, Failure> {
        match self.call("describe", vec![Self::text(parts), CrowValue::ok(Value::Stream(s.clone())), Self::text(sql)])?.value {
            Value::Frame(f) => Ok(*f),
            other => Err(Failure::new(format!("the driver's describe answered {}", other.type_name()), false)),
        }
    }

    fn cancel(&self, parts: &str, s: &CrowStream) -> Result<(), Failure> {
        self.call("cancel", vec![Self::text(parts), CrowValue::ok(Value::Stream(s.clone()))]).map(|_| ())
    }
}

/// `crow db describe <url> <sql>`: the columns a statement answers on a
/// live connection, each marked where it can hold NULL. The compiler asks
/// with `-` for the url, which it writes on the input and leaves open while
/// it waits: the input's end says that it is gone, and the question is
/// withdrawn (a build that was stopped had left the server at work on it).
/// So is one the server has not answered in the time it is given and a
/// little more, for the way there and back.
pub fn describe_url(url: &str, sql: &str) -> Result<Vec<(String, String)>, String> {
    if url != "-" {
        tooling_ready()?;
        return crow_db::describe::of_url(url, sql);
    }
    let mut address = String::new();
    std::io::stdin().read_line(&mut address).map_err(|e| format!("cannot read the url on the input: {}", e))?;
    std::thread::spawn(|| {
        let _ended = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        withdraw("nobody waits for this answer any more".to_string());
    });
    tooling_ready()?;
    let seconds = crow_db::describe::seconds_given();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(seconds + 5));
        withdraw(format!("it had not said after {} s what this statement answers, and was told to stop", seconds + 5));
    });
    let answered = crow_db::describe::of_url(address.trim_end(), sql);
    answered.map_err(|e| WITHDRAWN.lock().unwrap_or_else(|p| p.into_inner()).take().unwrap_or(e))
}

/// Why `crow db describe` gave its question up, once it did.
static WITHDRAWN: Mutex<Option<String>> = Mutex::new(None);

/// Give the question up: the server is told to stop the statement, as when
/// a program is stopped, and the process ends with the reason — said by the
/// thread that asked, or here where a server that says nothing holds it.
fn withdraw(why: String) {
    WITHDRAWN.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(|| why.clone());
    crow_runtime::cancel::shutdown();
    std::thread::sleep(std::time::Duration::from_secs(1));
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("{}\n", why).as_bytes());
    std::process::exit(1);
}

/// `crow db apply <dir> <url>`: the `.sql` files of the directory not yet
/// applied on the database, in name order, each recorded; the line to
/// print says how many were new.
pub fn apply_migrations(dir: &str, url: &str) -> Result<String, String> {
    tooling_ready()?;
    let db = crow_db::connect(url, Some(1))?;
    let n = db.migrate(dir)?;
    Ok(format!("applied {} migration{} from {} on {}", n, if n == 1 { "" } else { "s" }, dir, crow_db::shown_url(url)))
}
