//! Short jobs off the UI thread (an answer from kino.pub, a look into the
//! library): eight workers for the life of the app, instead of a thread a
//! request — a page opening asked for thirty at once, a search one a key.
use std::sync::{Mutex, OnceLock, mpsc};

type Job = Box<dyn FnOnce() + Send>;

/// Runs `job` on a worker (in the order asked while all are busy).
pub fn run<T>(job: impl FnOnce() -> T + Send + 'static) {
    static QUEUE: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = std::sync::Arc::new(Mutex::new(rx));
        for i in 0..8 {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("job {i}")).spawn(move || {
                loop {
                    // The lock only for the take: the job runs without it.
                    let job = rx.lock().unwrap().recv();
                    match job {
                        Ok(job) => job(),
                        Err(_) => return,
                    }
                }
            });
        }
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(Box::new(move || drop(job())));
}

#[cfg(test)]
mod tests {
    #[test]
    fn jobs_run_and_answer() {
        let (tx, rx) = std::sync::mpsc::channel();
        for i in 0..40 {
            let tx = tx.clone();
            super::run(move || tx.send(i).unwrap());
        }
        let mut got: Vec<i32> = (0..40).map(|_| rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap()).collect();
        got.sort();
        assert_eq!(got, (0..40).collect::<Vec<_>>());
    }
}
