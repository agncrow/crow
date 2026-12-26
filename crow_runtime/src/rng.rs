//! Global seeded RNG for reproducible random number generation.
//!
//! When `set_seed(n)` is called, all subsequent random tensor operations
//! use a deterministic RNG seeded with `n`. When no seed is set (or after
//! `clear_seed()`), random operations use the thread-local RNG.

use std::sync::Mutex;

use rand::rngs::StdRng;
use rand::SeedableRng;

static GLOBAL_RNG: Mutex<Option<StdRng>> = Mutex::new(None);

/// Set the global seed for reproducibility. All subsequent random tensor
/// operations will use a deterministic RNG seeded with this value.
pub fn set_seed(seed: u64) {
    // (the variable's first, or the first draw puts it in this one's place)
    seed_from_env();
    start_from(seed);
}

fn start_from(seed: u64) {
    let mut rng = crate::lock(&GLOBAL_RNG);
    *rng = Some(StdRng::seed_from_u64(seed));
}

/// A replay of recordings (`crow test --fixtures`) seeds every program it
/// runs as the recording was: `CROW_SEED` is the seed, taken before the
/// first draw or the program's own seed.
fn seed_from_env() {
    static FROM_ENV: std::sync::Once = std::sync::Once::new();
    FROM_ENV.call_once(|| {
        if let Some(seed) = std::env::var("CROW_SEED").ok().and_then(|s| s.trim().parse::<u64>().ok()) {
            start_from(seed);
        }
    });
}

/// Clear the global seed. Random operations revert to thread-local RNG.
pub fn clear_seed() {
    let mut rng = crate::lock(&GLOBAL_RNG);
    *rng = None;
}

/// Generate random data using the global seeded RNG if available,
/// otherwise using a thread-local RNG. Takes a size and a function
/// that generates one sample from an RNG.
pub fn gen_random_vec(n: usize, mut sample_fn: impl FnMut(&mut StdRng) -> f64) -> Vec<f64> {
    seed_from_env();
    let mut guard = crate::lock(&GLOBAL_RNG);
    if let Some(ref mut rng) = *guard {
        (0..n).map(|_| sample_fn(rng)).collect()
    } else {
        drop(guard);
        let mut rng = StdRng::seed_from_u64(rand::random());
        (0..n).map(|_| sample_fn(&mut rng)).collect()
    }
}

/// Run a closure that needs mutable access to the RNG (e.g., for shuffle).
pub fn with_rng(f: impl FnOnce(&mut StdRng)) {
    seed_from_env();
    let mut guard = crate::lock(&GLOBAL_RNG);
    if let Some(ref mut rng) = *guard {
        f(rng);
    } else {
        drop(guard);
        let mut rng = StdRng::seed_from_u64(rand::random());
        f(&mut rng);
    }
}

#[cfg(test)]
mod tests {
    /// A seed the program sets holds where `CROW_SEED` is given as well (the
    /// first draw had put the variable's in its place), and the variable's
    /// where it sets none. The variable is read once in a process, so each
    /// is drawn in a run of this test of its own.
    #[test]
    fn a_programs_seed_holds_under_the_variables() {
        const DRAWS: &str = "CROW_TEST_DRAWS";
        let draw = || super::gen_random_vec(3, |r| rand::RngExt::random::<f64>(r));
        if let Ok(seed) = std::env::var(DRAWS) {
            if let Ok(seed) = seed.parse() {
                super::set_seed(seed);
            }
            println!("drew {:?}", draw());
            return;
        }
        let run = |own: &str, variable: Option<&str>| {
            let mut c = std::process::Command::new(std::env::current_exe().expect("this program"));
            c.args(["--exact", "rng::tests::a_programs_seed_holds_under_the_variables", "--nocapture"]).env(DRAWS, own);
            match variable {
                Some(v) => c.env("CROW_SEED", v),
                None => c.env_remove("CROW_SEED"),
            };
            let out = String::from_utf8_lossy(&c.output().expect("a run").stdout).into_owned();
            out.lines().find_map(|l| l.split_once("drew ")).expect("the draws").1.to_string()
        };
        let seven = run("7", None);
        assert_eq!(run("7", Some("0")), seven);
        assert_eq!(run("none", Some("7")), seven);
        assert_ne!(run("none", Some("0")), seven);
    }
}
