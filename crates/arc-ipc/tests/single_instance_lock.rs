#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::sync::{Arc, Barrier};
use std::thread;

use arc_ipc::{InstanceLock, IpcError};
use tempfile::TempDir;

#[test]
fn f06_single_instance_lock_prevents_double_acquire_and_releases_on_drop() {
    let dir = TempDir::new().unwrap();
    let lock_path = dir.path().join("arcd.lock");

    let first = InstanceLock::acquire(&lock_path).unwrap();
    assert_eq!(first.path(), lock_path.as_path());

    let second_err = InstanceLock::acquire(&lock_path).unwrap_err();
    assert!(matches!(second_err, IpcError::AlreadyRunning { .. }));

    drop(first);

    let reacquired = InstanceLock::acquire(&lock_path).unwrap();
    drop(reacquired);
}

#[test]
fn f06_concurrent_threads_only_one_wins_instance_lock() {
    let dir = TempDir::new().unwrap();
    let lock_path = dir.path().join("arcd.lock");
    let workers = 8usize;
    let start_barrier = Arc::new(Barrier::new(workers));
    let done_barrier = Arc::new(Barrier::new(workers));

    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let p = lock_path.clone();
        let start = Arc::clone(&start_barrier);
        let done = Arc::clone(&done_barrier);
        handles.push(thread::spawn(move || {
            start.wait();
            let res = InstanceLock::acquire(&p);
            // Hold any acquired lock until every worker has attempted `acquire`.
            done.wait();
            match res {
                Ok(lock) => {
                    drop(lock);
                    true
                }
                Err(IpcError::AlreadyRunning { .. }) => false,
                Err(other) => panic!("unexpected lock error: {other}"),
            }
        }));
    }

    let mut winners = 0usize;
    for handle in handles {
        if handle.join().unwrap() {
            winners += 1;
        }
    }
    assert_eq!(winners, 1);
}
