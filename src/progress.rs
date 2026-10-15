use std::{
    collections::{HashSet, VecDeque},
    io::Write,
    path::Path,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU8, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[cfg(not(target_has_atomic = "64"))]
use portable_atomic::AtomicU64;
#[cfg(target_has_atomic = "64")]
use std::sync::atomic::AtomicU64;

use crate::display::human_readable_number;

/* -------------------------------------------------------------------------- */

pub const ORDERING: Ordering = Ordering::Relaxed;

const SPINNER_SLEEP_TIME: u64 = 100;
const PROGRESS_CHARS: [char; 4] = ['-', '\\', '|', '/'];
const PROGRESS_CHARS_LEN: usize = PROGRESS_CHARS.len();

pub trait ThreadSyncTrait<T> {
    fn set(&self, val: T);
    fn get(&self) -> T;
}

#[derive(Default)]
pub struct ThreadStringWrapper {
    inner: RwLock<String>,
}

impl ThreadSyncTrait<String> for ThreadStringWrapper {
    fn set(&self, val: String) {
        *self.inner.write().unwrap() = val;
    }

    fn get(&self) -> String {
        (*self.inner.read().unwrap()).clone()
    }
}

/* -------------------------------------------------------------------------- */

// creating an enum this way allows to have simpler syntax compared to a Mutex or a RwLock
#[allow(non_snake_case)]
pub mod Operation {
    pub const INDEXING: u8 = 0;
    pub const PREPARING: u8 = 1;
}

#[derive(Default)]
pub struct PAtomicInfo {
    pub num_files: AtomicUsize,
    pub total_file_size: AtomicU64,
    pub state: AtomicU8,
    pub current_path: ThreadStringWrapper,
}

impl PAtomicInfo {
    pub fn clear_state(&self, dir: &Path) {
        self.state.store(Operation::INDEXING, ORDERING);
        let dir_name = dir.to_string_lossy().to_string();
        self.current_path.set(dir_name);
        self.total_file_size.store(0, ORDERING);
        self.num_files.store(0, ORDERING);
    }
}

#[derive(Default)]
pub struct RuntimeErrors {
    pub no_permissions: HashSet<String>,
    pub file_not_found: HashSet<String>,
    pub unknown_error: HashSet<String>,
    pub interrupted_error: i32,
}

/* -------------------------------------------------------------------------- */

#[derive(Debug)]
pub struct RateEstimator {
    history: VecDeque<(Instant, usize)>,
    window: Duration,
    last_files: usize,
    last_path: String,
    last_state: u8,
}

impl RateEstimator {
    pub fn new(window: Duration) -> Self {
        Self {
            history: VecDeque::new(),
            window,
            last_files: 0,
            last_path: String::new(),
            last_state: Operation::INDEXING,
        }
    }

    pub fn update(
        &mut self,
        now: Instant,
        current_path: &str,
        current_state: u8,
        current_files: usize,
    ) -> usize {
        if current_files < self.last_files
            || (!self.last_path.is_empty() && current_path != self.last_path)
            || (self.last_state == Operation::PREPARING && current_state == Operation::INDEXING)
        {
            self.history.clear();
            self.last_path = current_path.to_string();
        } else if self.last_path.is_empty() {
            self.last_path = current_path.to_string();
        }
        self.last_files = current_files;
        self.last_state = current_state;

        self.history.push_back((now, current_files));

        while self.history.len() > 2 && now.duration_since(self.history[1].0) >= self.window {
            self.history.pop_front();
        }

        if let Some(&(oldest_time, oldest_files)) = self.history.front() {
            let elapsed = now.duration_since(oldest_time).as_secs_f64();
            if elapsed > 0.05 {
                let files_delta = current_files.saturating_sub(oldest_files);
                return (files_delta as f64 / elapsed).round() as usize;
            }
        }
        0
    }
}

fn format_preparing_str(
    prog_char: char,
    data: &PAtomicInfo,
    output_display: &str,
    current_path: &str,
) -> String {
    let size = human_readable_number(data.total_file_size.load(ORDERING), output_display);
    format!("Preparing: {current_path} {size} ... {prog_char}")
}

fn format_indexing_str(
    prog_char: char,
    data: &PAtomicInfo,
    output_display: &str,
    current_path: &str,
    file_count: usize,
    files_per_sec: usize,
) -> String {
    let size = human_readable_number(data.total_file_size.load(ORDERING), output_display);
    let file_str = format!("{file_count} files ({files_per_sec} files/s), {size}");
    format!("Indexing: {current_path} {file_str} ... {prog_char}")
}

pub struct PIndicator {
    pub thread: Option<(Sender<()>, JoinHandle<()>)>,
    pub data: Arc<PAtomicInfo>,
}

impl PIndicator {
    pub fn build_me() -> Self {
        Self {
            thread: None,
            data: Arc::new(PAtomicInfo {
                ..Default::default()
            }),
        }
    }

    pub fn spawn(&mut self, output_display: String) {
        let data = self.data.clone();
        let (stop_handler, receiver) = mpsc::channel::<()>();

        let time_info_thread = std::thread::spawn(move || {
            let mut progress_char_i: usize = 0;
            let mut stderr = std::io::stderr();
            let mut msg = "".to_string();
            let mut rate_estimator = RateEstimator::new(Duration::from_millis(1500));
            rate_estimator.update(
                Instant::now(),
                &data.current_path.get(),
                data.state.load(ORDERING),
                data.num_files.load(ORDERING),
            );

            // While the timeout triggers we go round the loop
            // If we disconnect or the sender sends its message we exit the while loop
            while let Err(RecvTimeoutError::Timeout) =
                receiver.recv_timeout(Duration::from_millis(SPINNER_SLEEP_TIME))
            {
                // Clear the text written by 'write!'& Return at the start of line
                let clear = format!("\r{:width$}", " ", width = msg.len());
                write!(stderr, "{clear}").unwrap();
                let prog_char = PROGRESS_CHARS[progress_char_i];

                let state = data.state.load(ORDERING);
                let current_path = data.current_path.get();
                let current_files = data.num_files.load(ORDERING);
                let files_per_sec = rate_estimator.update(
                    Instant::now(),
                    &current_path,
                    state,
                    current_files,
                );

                msg = match state {
                    Operation::INDEXING => format_indexing_str(
                        prog_char,
                        &data,
                        &output_display,
                        &current_path,
                        current_files,
                        files_per_sec,
                    ),
                    Operation::PREPARING => format_preparing_str(
                        prog_char,
                        &data,
                        &output_display,
                        &current_path,
                    ),
                    _ => panic!("Unknown State"),
                };

                write!(stderr, "\r{msg}").unwrap();
                stderr.flush().unwrap();

                progress_char_i += 1;
                progress_char_i %= PROGRESS_CHARS_LEN;
            }

            let clear = format!("\r{:width$}", " ", width = msg.len());
            write!(stderr, "{clear}").unwrap();
            write!(stderr, "\r").unwrap();
            stderr.flush().unwrap();
        });
        self.thread = Some((stop_handler, time_info_thread))
    }

    pub fn stop(self) {
        if let Some((stop_handler, thread)) = self.thread {
            stop_handler.send(()).unwrap();
            thread.join().unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_indexing_str() {
        let data = PAtomicInfo::default();
        data.total_file_size.store(1024 * 1024 * 5, ORDERING);
        let s = format_indexing_str('-', &data, "si", "/tmp/test", 1234, 567);
        assert_eq!(s, "Indexing: /tmp/test 1234 files (567 files/s), 5.2M ... -");
    }

    #[test]
    fn test_format_preparing_str() {
        let data = PAtomicInfo::default();
        data.total_file_size.store(1024 * 1024 * 5, ORDERING);
        let s = format_preparing_str('/', &data, "si", "/tmp/test");
        assert_eq!(s, "Preparing: /tmp/test 5.2M ... /");
    }

    #[test]
    fn test_rate_estimator_basic() {
        let mut estimator = RateEstimator::new(Duration::from_millis(1500));
        let t0 = Instant::now();

        // Initial update with no elapsed time
        let rate0 = estimator.update(t0, "/test", Operation::INDEXING, 0);
        assert_eq!(rate0, 0);

        // After 500ms, 500 files processed -> 1000 files/s
        let t1 = t0 + Duration::from_millis(500);
        let rate1 = estimator.update(t1, "/test", Operation::INDEXING, 500);
        assert_eq!(rate1, 1000);

        // After 1000ms, 1500 files processed -> 1500 files / 1.0s = 1500 files/s
        let t2 = t0 + Duration::from_millis(1000);
        let rate2 = estimator.update(t2, "/test", Operation::INDEXING, 1500);
        assert_eq!(rate2, 1500);

        // After 2000ms, 3000 files processed -> rolling window drops t0 (kept t1 @ 500ms).
        // Elapsed = 2000 - 500 = 1500ms. Delta files = 3000 - 500 = 2500. Rate = 2500 / 1.5 = 1667
        let t3 = t0 + Duration::from_millis(2000);
        let rate3 = estimator.update(t3, "/test", Operation::INDEXING, 3000);
        assert_eq!(rate3, 1667);
    }

    #[test]
    fn test_rate_estimator_reset_on_path_change() {
        let mut estimator = RateEstimator::new(Duration::from_millis(1500));
        let t0 = Instant::now();
        estimator.update(t0, "/dir_a", Operation::INDEXING, 0);

        let t1 = t0 + Duration::from_millis(500);
        let rate1 = estimator.update(t1, "/dir_a", Operation::INDEXING, 1000);
        assert_eq!(rate1, 2000);

        // Path change resets history
        let t2 = t1 + Duration::from_millis(100);
        let rate2 = estimator.update(t2, "/dir_b", Operation::INDEXING, 10);
        assert_eq!(rate2, 0);
    }

    #[test]
    fn test_rate_estimator_reset_on_filecount_drop() {
        let mut estimator = RateEstimator::new(Duration::from_millis(1500));
        let t0 = Instant::now();
        estimator.update(t0, "/dir_a", Operation::INDEXING, 100);

        let t1 = t0 + Duration::from_millis(500);
        let rate1 = estimator.update(t1, "/dir_a", Operation::INDEXING, 1000);
        assert_eq!(rate1, 1800);

        // Filecount drop indicates reset
        let t2 = t1 + Duration::from_millis(100);
        let rate2 = estimator.update(t2, "/dir_a", Operation::INDEXING, 0);
        assert_eq!(rate2, 0);
    }

    #[test]
    fn test_rate_estimator_stalled() {
        let mut estimator = RateEstimator::new(Duration::from_millis(1000));
        let t0 = Instant::now();
        estimator.update(t0, "/dir_a", Operation::INDEXING, 0);

        let t1 = t0 + Duration::from_millis(500);
        let rate1 = estimator.update(t1, "/dir_a", Operation::INDEXING, 500);
        assert_eq!(rate1, 1000);

        // Stalled: no new files for over 1000ms
        let t2 = t0 + Duration::from_millis(1600);
        let _ = estimator.update(t2, "/dir_a", Operation::INDEXING, 500);
        let t3 = t0 + Duration::from_millis(2200);
        let rate3 = estimator.update(t3, "/dir_a", Operation::INDEXING, 500);
        assert_eq!(rate3, 0);
    }
}
