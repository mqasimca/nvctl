//! Shared process-lifetime helpers for command sessions.

use crate::error::{AppError, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) fn install_shutdown_handler() -> Result<Arc<AtomicBool>> {
    let running = Arc::new(AtomicBool::new(true));
    let running_for_signal = Arc::clone(&running);
    ctrlc::set_handler(move || running_for_signal.store(false, Ordering::SeqCst)).map_err(
        |error| {
            AppError::Io(std::io::Error::other(format!(
                "failed to install shutdown handler: {error}"
            )))
        },
    )?;
    Ok(running)
}

pub(crate) fn wait_while_running(running: &AtomicBool, duration: Duration) {
    let start = Instant::now();
    while running.load(Ordering::Relaxed) {
        let remaining = duration.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_the_longest_interval_waits_until_shutdown() {
        let running = AtomicBool::new(true);
        std::thread::scope(|scope| {
            let (done, result) = std::sync::mpsc::channel();
            let running = &running;
            scope.spawn(move || {
                wait_while_running(running, Duration::MAX);
                done.send(()).unwrap();
            });
            let early = result.recv_timeout(Duration::from_millis(30));
            running.store(false, Ordering::Relaxed);
            assert_eq!(early, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
            result.recv().unwrap();
        });
    }
}
