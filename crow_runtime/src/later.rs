//! `later[fn]` — background work for scripts and servers.
//!
//! Semantics: the fn runs off the caller's path on its own thread;
//! schedules of the same fn coalesce, never stack — one asked while the fn
//! is in flight runs once more when it ends (the latest schedule's work,
//! however many arrived meanwhile), so its last run reads every write made
//! before it (spec §15); `running[fn]` reports in-flight status; the
//! process waits for all pending work before exiting (`wait_all`, emitted
//! at the end of main). In the interpreter the work runs synchronously
//! inline — a legal schedule — which keeps tests deterministic.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

/// Work a schedule hands over.
type Work = Box<dyn FnOnce() + Send>;

/// The names in flight, each with the work asked again while it ran.
fn registry() -> &'static Mutex<HashMap<String, Option<Work>>> {
    static R: OnceLock<Mutex<HashMap<String, Option<Work>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn handles() -> &'static Mutex<Vec<JoinHandle<()>>> {
    static H: OnceLock<Mutex<Vec<JoinHandle<()>>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(Vec::new()))
}

/// Frees the name where the work panics (a work that ends frees it under
/// the registry's lock, deciding there that nothing was asked again).
struct InFlight(String);
impl Drop for InFlight {
    fn drop(&mut self) {
        if std::thread::panicking() {
            crate::lock(registry()).remove(&self.0);
        }
    }
}

/// Schedule `work` under `name`. Returns true where it starts a run, false
/// where a run of the name is in flight: then it runs once more when that
/// run ends (the latest schedule's work).
pub fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    {
        let mut reg = crate::lock(registry());
        if let Some(again) = reg.get_mut(name) {
            *again = Some(Box::new(work));
            return false;
        }
        reg.insert(name.to_string(), None);
    }
    let guard_name = name.to_string();
    // (its stack as deep as the program's own: a recursion the program holds
    // had overflown it, and ended the program)
    let thread = std::thread::Builder::new().name("crow-later".to_string()).stack_size(crate::stops::STACK);
    let started = thread.spawn(move || {
        let _guard = InFlight(guard_name.clone());
        let mut next: Work = Box::new(work);
        loop {
            // a stop inside the work ends the work, not the program, and
            // says why (spec §15: "a failure stops it ... the notice says
            // why"): the thread had ended in silence, while the
            // interpreter, running the work inline, ended the program
            if let Err(p) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(next)) {
                crate::display::flush_output();
                if let Some(crate::stops::Stop(text)) = p.downcast_ref::<crate::stops::Stop>() {
                    eprintln!("runtime error: {}", text);
                }
            }
            // asked again meanwhile: run once more; else the name is free,
            // decided under the lock a schedule takes
            let mut reg = crate::lock(registry());
            match reg.get_mut(&guard_name).and_then(Option::take) {
                Some(w) => next = w,
                None => {
                    reg.remove(&guard_name);
                    break;
                }
            }
        }
    });
    match started {
        Ok(handle) => {
            let mut handles = crate::lock(handles());
            // (a run that ended is let go: each a server's routes schedule
            // had kept its stack until the server ended)
            handles.retain(|h| !h.is_finished());
            handles.push(handle);
        }
        Err(e) => {
            crate::lock(registry()).remove(name);
            eprintln!("runtime error: later[{}] could not start: {}", name, e);
        }
    }
    true
}

/// Is a schedule with this name still in flight?
pub fn running(name: &str) -> bool {
    crate::lock(registry()).contains_key(name)
}

/// Block until every scheduled work item has finished. Called at the end
/// of main so background work can't silently vanish at exit.
pub fn wait_all() {
    loop {
        let handle = crate::lock(handles()).pop();
        match handle {
            Some(h) => {
                let _ = h.join();
            }
            None => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The registry and the handles are process-global: a test that joins
    /// while another spawns can join the other's job and return before its
    /// own ran. The tests take turns.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static L: OnceLock<Mutex<()>> = OnceLock::new();
        L.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn spawn_runs_and_wait_all_joins() {
        let _g = serial();
        static RAN: AtomicUsize = AtomicUsize::new(0);
        assert!(spawn("t1", || {
            RAN.fetch_add(1, Ordering::SeqCst);
        }));
        wait_all();
        assert_eq!(RAN.load(Ordering::SeqCst), 1);
        assert!(!running("t1"));
    }

    #[test]
    fn overlapping_schedules_coalesce() {
        let _g = serial();
        static RAN: AtomicUsize = AtomicUsize::new(0);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        assert!(spawn("t2", move || {
            rx.recv().unwrap();
            RAN.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(running("t2"));
        // Schedules while the first is blocked: the latest runs once more
        // when it ends, the earlier ones none.
        assert!(!spawn("t2", || {
            RAN.fetch_add(100, Ordering::SeqCst);
        }));
        assert!(!spawn("t2", || {
            RAN.fetch_add(1000, Ordering::SeqCst);
        }));
        tx.send(()).unwrap();
        wait_all();
        assert_eq!(RAN.load(Ordering::SeqCst), 1001);
        assert!(!running("t2"));
        // After completion the name is free again.
        assert!(spawn("t2", || {
            RAN.fetch_add(10, Ordering::SeqCst);
        }));
        wait_all();
        assert_eq!(RAN.load(Ordering::SeqCst), 1011);
    }

    /// A schedule holds as deep a recursion as the program's own code: past
    /// two megabytes of stack the whole program had ended.
    #[test]
    fn work_recurses_as_deep_as_the_program() {
        let _g = serial();
        #[inline(never)]
        fn down(k: u64, pad: [u64; 64]) -> u64 {
            let next = std::hint::black_box(pad.map(|x| x ^ k));
            if k == 0 { next[0] } else { down(k - 1, next) + next[1] % 2 }
        }
        static RAN: AtomicUsize = AtomicUsize::new(0);
        assert!(spawn("t4", || {
            let _ = std::hint::black_box(down(crate::stops::DEPTH as u64, [1; 64]));
            RAN.fetch_add(1, Ordering::SeqCst);
        }));
        wait_all();
        assert_eq!(RAN.load(Ordering::SeqCst), 1);
    }

    /// A run that ended is let go at the next schedule: a server that
    /// schedules work for each request had kept every one, with its stack.
    #[test]
    fn ended_runs_are_let_go() {
        let _g = serial();
        for i in 0..50 {
            let name = format!("t5-{}", i);
            assert!(spawn(&name, || {}));
            while running(&name) || crate::lock(handles()).iter().any(|h| !h.is_finished()) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(crate::lock(handles()).len(), 1);
        wait_all();
    }

    #[test]
    fn panicking_work_frees_the_name() {
        let _g = serial();
        assert!(spawn("t3", || panic!("boom")));
        wait_all();
        assert!(!running("t3"), "panic must not leak the in-flight entry");
    }
}
