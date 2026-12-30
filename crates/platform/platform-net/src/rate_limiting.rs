//! Port of `libraries/fc/src/network/rate_limiting.cpp` and
//! `libraries/fc/include/fc/network/rate_limiting.hpp`.
//!
//! The C++ `rate_limiting_group` was a set of token buckets driven by fc's
//! cooperative futures: reads and writes were queued as operations, a
//! background loop refilled the buckets and performed the permitted ones, and
//! `tcp_socket_io_hooks` connected it to sockets. Rattle's threading model
//! replaces fc futures (see `platform-thread`), so this crate ports the parts
//! that are pure arithmetic:
//!
//! * [`AverageRateMeter`] – the exponentially weighted transfer-rate meter;
//! * [`TokenBucket`] – token refill and shortest-operation-first allocation,
//!   the body of `process_pending_operations`;
//! * [`RateLimitingGroup`] – the configuration surface (limits, burstiness,
//!   time constant, measured rates).
//!
//! The asynchronous operation queues and promises are replaced by a
//! synchronous [`RateLimitHooks`] handle that [`crate::tcp_socket::TcpSocket`]
//! consults before each read and write. `add_tcp_socket`/`remove_tcp_socket`
//! become installing/clearing that handle on a socket; `net-node` installs it
//! on every peer socket it creates, so configured upload/download limits are
//! enforced.
//!
//! Because the port is single-threaded and sockets may be used from helper
//! threads (notably the blocking message-connection read loop), the bucket
//! state is an `Arc<Mutex<...>>`. When no token is available the hooked call
//! waits in small steps rather than failing with `WouldBlock`; a small write
//! may therefore split across several calls (as the C++ hook did).

use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One second in microseconds, the unit `fc::microseconds` counts.
const MICROS_PER_SECOND: u64 = 1_000_000;

/// The C++ `_granularity`: how often tokens are added.
pub const DEFAULT_GRANULARITY: Duration = Duration::from_millis(50);

/// The C++ default time constant of an `average_rate_meter`: ten seconds.
pub const DEFAULT_RATE_TIME_CONSTANT: Duration = Duration::from_secs(10);

/// The current time in microseconds since the Unix epoch, the unit
/// `fc::time_point::now()` used.
pub fn now_micros() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_micros() as u64)
        .unwrap_or(0)
}

/// `average_rate_meter`: an exponentially weighted average of bytes per
/// second, with a configurable time constant.
#[derive(Debug, Clone, PartialEq)]
pub struct AverageRateMeter {
    average_rate: f64,
    unaccounted_bytes: u32,
    last_update_time: u64,
    time_constant: u64,
}

impl AverageRateMeter {
    /// `average_rate_meter(const microseconds& time_constant)`.
    pub fn new(time_constant: Duration) -> Self {
        Self {
            average_rate: 0.0,
            unaccounted_bytes: 0,
            last_update_time: 0,
            time_constant: time_constant.as_micros() as u64,
        }
    }

    /// The C++ default constructor argument, `seconds(10)`.
    pub fn with_default_time_constant() -> Self {
        Self::new(DEFAULT_RATE_TIME_CONSTANT)
    }

    /// `set_time_constant`.
    pub fn set_time_constant(&mut self, time_constant: Duration) {
        self.time_constant = time_constant.as_micros() as u64;
    }

    /// The configured time constant.
    pub fn time_constant(&self) -> Duration {
        Duration::from_micros(self.time_constant)
    }

    /// The raw average, in bytes per second. `get_average_rate` truncates it.
    pub fn average_rate(&self) -> f64 {
        self.average_rate
    }

    /// `update(bytes_transferred)`: fold a transfer into the average.
    ///
    /// `now_micros` replaces `time_point::now()`, so tests can drive the
    /// clock. Bytes that arrive before time has advanced are kept for the
    /// next update.
    pub fn update(&mut self, now_micros: u64, mut bytes_transferred: u32) {
        if now_micros <= self.last_update_time {
            // The C++ added into a uint32_t, which wraps.
            self.unaccounted_bytes = self.unaccounted_bytes.wrapping_add(bytes_transferred);
            return;
        }
        let time_since_last_update = now_micros - self.last_update_time;
        if time_since_last_update > self.time_constant {
            self.average_rate =
                f64::from(bytes_transferred) / (self.time_constant as f64 / MICROS_PER_SECOND as f64);
        } else {
            bytes_transferred = bytes_transferred.wrapping_add(self.unaccounted_bytes);
            let seconds_since_last_update = time_since_last_update as f64 / MICROS_PER_SECOND as f64;
            let rate_since_last_update = f64::from(bytes_transferred) / seconds_since_last_update;
            let alpha = time_since_last_update as f64 / self.time_constant as f64;
            self.average_rate = rate_since_last_update * alpha + self.average_rate * (1.0 - alpha);
        }
        self.last_update_time = now_micros;
        self.unaccounted_bytes = 0;
    }

    /// `get_average_rate`: update with zero bytes and truncate to `uint32_t`.
    ///
    /// A negative or out-of-range average is not possible from normal input;
    /// Rust's float-to-int cast saturates where the C++ cast was undefined.
    pub fn get_average_rate(&mut self, now_micros: u64) -> u32 {
        self.update(now_micros, 0);
        self.average_rate as u32
    }
}

impl Default for AverageRateMeter {
    fn default() -> Self {
        Self::with_default_time_constant()
    }
}

/// The token bucket half of `rate_limiting_group_impl`.
///
/// One bucket stands for the read or the write direction. `process` is the
/// arithmetic of `process_pending_operations`: refill from elapsed time, add
/// back unused tokens, cap at `limit × burstiness`, and share the tokens out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBucket {
    limit_bytes_per_second: u32,
    burstiness_in_seconds: u32,
    tokens: u32,
    unused_tokens: u32,
    last_iteration_start_time: u64,
}

impl TokenBucket {
    /// A bucket that starts full, as `_read_tokens(download_bytes_per_second)`
    /// and `_write_tokens(upload_bytes_per_second)` did.
    pub fn new(limit_bytes_per_second: u32, burstiness_in_seconds: u32) -> Self {
        Self {
            limit_bytes_per_second,
            burstiness_in_seconds,
            tokens: limit_bytes_per_second,
            unused_tokens: 0,
            last_iteration_start_time: 0,
        }
    }

    /// The configured bytes-per-second limit.
    pub fn limit_bytes_per_second(&self) -> u32 {
        self.limit_bytes_per_second
    }

    /// `set_upload_limit` / `set_download_limit`: the C++ only overwrote the
    /// field, leaving the tokens as they were.
    pub fn set_limit_bytes_per_second(&mut self, limit: u32) {
        self.limit_bytes_per_second = limit;
    }

    /// The burst size in seconds.
    pub fn burstiness_in_seconds(&self) -> u32 {
        self.burstiness_in_seconds
    }

    /// Set the burst size in seconds.
    pub fn set_burstiness_in_seconds(&mut self, seconds: u32) {
        self.burstiness_in_seconds = seconds;
    }

    /// Tokens available right now.
    pub fn tokens(&self) -> u32 {
        self.tokens
    }

    /// Tokens returned by completed operations but not yet refilled.
    pub fn unused_tokens(&self) -> u32 {
        self.unused_tokens
    }

    /// `_unused_read_tokens += permitted_length - bytes_read`: give back what
    /// an operation was allowed but did not use.
    pub fn return_unused_tokens(&mut self, tokens: u32) {
        // The C++ added into a uint32_t; saturate instead of wrapping.
        self.unused_tokens = self.unused_tokens.saturating_add(tokens);
    }

    /// Refill and allocate for a batch of pending operations, returning the
    /// number of bytes permitted for each, in the input order.
    ///
    /// A zero limit means "unlimited" and permits every operation, as the
    /// C++ `else` branch did.
    pub fn process(&mut self, now_micros: u64, lengths: &[u64]) -> Vec<u64> {
        if self.limit_bytes_per_second == 0 {
            self.last_iteration_start_time = now_micros;
            return lengths.to_vec();
        }

        // Time since the last iteration, clamped to one second.
        let time_since_last_iteration =
            now_micros.saturating_sub(self.last_iteration_start_time).min(MICROS_PER_SECOND);
        let added = (u64::from(self.limit_bytes_per_second) * time_since_last_iteration
            / MICROS_PER_SECOND) as u32;
        // The C++ used wrapping uint32_t additions; saturate here.
        self.tokens = self.tokens.saturating_add(added);
        self.tokens = self.tokens.saturating_add(self.unused_tokens);
        self.unused_tokens = 0;
        // The C++ computed the cap in uint32_t, which can overflow. Use 64 bits
        // and clamp to the token range instead.
        let cap = u64::from(self.limit_bytes_per_second) * u64::from(self.burstiness_in_seconds);
        self.tokens = self.tokens.min(u32::try_from(cap).unwrap_or(u32::MAX));

        let mut permitted = vec![0u64; lengths.len()];
        let mut bytes_remaining = self.tokens;
        // Shortest operation first. The C++ sorted descending and popped from
        // the back; equal lengths get an index tiebreak for determinism.
        let mut order: Vec<usize> = (0..lengths.len()).collect();
        order.sort_by(|&left, &right| lengths[left].cmp(&lengths[right]).then(left.cmp(&right)));
        let mut remaining = lengths.len();
        for &index in &order {
            let bytes_permitted_for_this_operation = bytes_remaining / remaining as u32;
            let bytes_allocated_for_this_operation =
                lengths[index].min(u64::from(bytes_permitted_for_this_operation));
            permitted[index] = bytes_allocated_for_this_operation;
            bytes_remaining -= bytes_allocated_for_this_operation as u32;
            remaining -= 1;
        }
        self.tokens = bytes_remaining;
        // Preserve elapsed time while less than a whole token has accrued.
        // Otherwise a limit below 20 B/s (one token per 50 ms granularity)
        // would round to zero added tokens on every poll and never refill.
        if added > 0 {
            self.last_iteration_start_time = now_micros;
        }
        permitted
    }
}

/// The shared token buckets and measured rates behind a [`RateLimitingGroup`].
#[derive(Debug)]
struct RateLimitState {
    upload_bytes_per_second: u32,
    download_bytes_per_second: u32,
    burstiness_in_seconds: u32,
    granularity: Duration,
    read_bucket: TokenBucket,
    write_bucket: TokenBucket,
    actual_upload_rate: AverageRateMeter,
    actual_download_rate: AverageRateMeter,
}

/// The socket hook installed by `rate_limiting_group::add_tcp_socket`.
///
/// Cloning the handle shares the same limits, buckets and rate meters with
/// the owning [`RateLimitingGroup`] and every peer socket that received it.
#[derive(Clone, Debug)]
pub struct RateLimitHooks {
    state: Arc<Mutex<RateLimitState>>,
}

impl RateLimitHooks {
    fn lock(&self) -> std::sync::MutexGuard<'_, RateLimitState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Acquire permission to read at most `requested` bytes, waiting until at
    /// least one byte is permitted when a download limit is configured.
    pub fn acquire_read(&self, requested: usize) -> usize {
        self.acquire(requested, true)
    }

    /// Acquire permission to write at most `requested` bytes.
    pub fn acquire_write(&self, requested: usize) -> usize {
        self.acquire(requested, false)
    }

    /// Try to acquire read permission without waiting. `None` means the
    /// caller should retry from its event loop when tokens have refilled.
    pub fn try_acquire_read(&self, requested: usize) -> Option<usize> {
        self.try_acquire(requested, true)
    }

    /// Try to acquire write permission without waiting.
    pub fn try_acquire_write(&self, requested: usize) -> Option<usize> {
        self.try_acquire(requested, false)
    }

    fn try_acquire(&self, requested: usize, read: bool) -> Option<usize> {
        if requested == 0 {
            return Some(0);
        }
        let mut state = self.lock();
        let now = now_micros();
        let (limit, permitted) = if read {
            (
                state.download_bytes_per_second,
                state.read_bucket.process(now, &[requested as u64])[0] as usize,
            )
        } else {
            (
                state.upload_bytes_per_second,
                state.write_bucket.process(now, &[requested as u64])[0] as usize,
            )
        };
        if permitted > 0 || limit == 0 {
            Some(permitted)
        } else {
            None
        }
    }

    fn acquire(&self, requested: usize, read: bool) -> usize {
        if requested == 0 {
            return 0;
        }
        loop {
            let sleep = {
                let mut state = self.lock();
                let now = now_micros();
                let (limit, permitted) = if read {
                    (
                        state.download_bytes_per_second,
                        state.read_bucket.process(now, &[requested as u64])[0] as usize,
                    )
                } else {
                    (
                        state.upload_bytes_per_second,
                        state.write_bucket.process(now, &[requested as u64])[0] as usize,
                    )
                };
                if permitted > 0 || limit == 0 {
                    return permitted;
                }
                // No whole token arrived yet. Wake up at the granularity bound
                // (or sooner for very high limits) to refill again.
                let token_micros = 1_000_000u64 / u64::from(limit.max(1));
                let wait_micros = token_micros.min(state.granularity.as_micros() as u64).max(1000);
                Duration::from_micros(wait_micros)
            };
            std::thread::sleep(sleep);
        }
    }

    /// Complete a read: return unused permission and account the bytes.
    pub fn complete_read(&self, permitted: usize, actual: usize) {
        let mut state = self.lock();
        let used = actual.min(permitted);
        if permitted > used {
            state
                .read_bucket
                .return_unused_tokens((permitted - used) as u32);
        }
        if used > 0 {
            state
                .actual_download_rate
                .update(now_micros(), used as u32);
        }
    }

    /// Cancel a permitted read without transferring bytes.
    pub fn cancel_read(&self, permitted: usize) {
        self.complete_read(permitted, 0);
    }

    /// Complete a write: return unused permission and account the bytes.
    pub fn complete_write(&self, permitted: usize, actual: usize) {
        let mut state = self.lock();
        let used = actual.min(permitted);
        if permitted > used {
            state
                .write_bucket
                .return_unused_tokens((permitted - used) as u32);
        }
        if used > 0 {
            state
                .actual_upload_rate
                .update(now_micros(), used as u32);
        }
    }

    /// Cancel a permitted write without transferring bytes.
    pub fn cancel_write(&self, permitted: usize) {
        self.complete_write(permitted, 0);
    }
}

/// The configuration surface of `rate_limiting_group`.
#[derive(Debug, Clone)]
pub struct RateLimitingGroup {
    state: Arc<Mutex<RateLimitState>>,
}

impl RateLimitingGroup {
    /// `rate_limiting_group(upload, download, burstiness = 1)`.
    pub fn new(
        upload_bytes_per_second: u32,
        download_bytes_per_second: u32,
        burstiness_in_seconds: u32,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(RateLimitState {
                upload_bytes_per_second,
                download_bytes_per_second,
                burstiness_in_seconds,
                granularity: DEFAULT_GRANULARITY,
                write_bucket: TokenBucket::new(
                    upload_bytes_per_second,
                    burstiness_in_seconds,
                ),
                read_bucket: TokenBucket::new(
                    download_bytes_per_second,
                    burstiness_in_seconds,
                ),
                actual_upload_rate: AverageRateMeter::default(),
                actual_download_rate: AverageRateMeter::default(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RateLimitState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The handle to install on a peer socket (`add_tcp_socket`).
    pub fn hooks(&self) -> RateLimitHooks {
        RateLimitHooks {
            state: Arc::clone(&self.state),
        }
    }

    /// `set_upload_limit`.
    pub fn set_upload_limit(&mut self, upload_bytes_per_second: u32) {
        let mut state = self.lock();
        state.upload_bytes_per_second = upload_bytes_per_second;
        state
            .write_bucket
            .set_limit_bytes_per_second(upload_bytes_per_second);
    }

    /// `get_upload_limit`.
    pub fn get_upload_limit(&self) -> u32 {
        self.lock().upload_bytes_per_second
    }

    /// `set_download_limit`.
    pub fn set_download_limit(&mut self, download_bytes_per_second: u32) {
        let mut state = self.lock();
        state.download_bytes_per_second = download_bytes_per_second;
        state
            .read_bucket
            .set_limit_bytes_per_second(download_bytes_per_second);
    }

    /// `get_download_limit`.
    pub fn get_download_limit(&self) -> u32 {
        self.lock().download_bytes_per_second
    }

    /// The burst size in seconds.
    pub fn burstiness_in_seconds(&self) -> u32 {
        self.lock().burstiness_in_seconds
    }

    /// `_granularity`, the refill period of the C++ processing loop.
    pub fn granularity(&self) -> Duration {
        self.lock().granularity
    }

    /// `get_actual_upload_rate`.
    pub fn get_actual_upload_rate(&mut self, now_micros: u64) -> u32 {
        self.lock().actual_upload_rate.get_average_rate(now_micros)
    }

    /// `get_actual_download_rate`.
    pub fn get_actual_download_rate(&mut self, now_micros: u64) -> u32 {
        self.lock().actual_download_rate.get_average_rate(now_micros)
    }

    /// `set_actual_rate_time_constant`.
    pub fn set_actual_rate_time_constant(&mut self, time_constant: Duration) {
        let mut state = self.lock();
        state.actual_upload_rate.set_time_constant(time_constant);
        state.actual_download_rate.set_time_constant(time_constant);
    }

    /// Record bytes moved by an upload, for `get_actual_upload_rate`.
    pub fn update_upload(&mut self, now_micros: u64, bytes: u32) {
        self.lock().actual_upload_rate.update(now_micros, bytes);
    }

    /// Record bytes moved by a download, for `get_actual_download_rate`.
    pub fn update_download(&mut self, now_micros: u64, bytes: u32) {
        self.lock().actual_download_rate.update(now_micros, bytes);
    }

    /// A token bucket for the upload direction.
    pub fn upload_bucket(&self) -> TokenBucket {
        let state = self.lock();
        TokenBucket::new(
            state.upload_bytes_per_second,
            state.burstiness_in_seconds,
        )
    }

    /// A token bucket for the download direction.
    pub fn download_bucket(&self) -> TokenBucket {
        let state = self.lock();
        TokenBucket::new(
            state.download_bytes_per_second,
            state.burstiness_in_seconds,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn average_rate_meter_matches_cpp_math() {
        let mut meter = AverageRateMeter::new(Duration::from_secs(10));
        // dt = 5 s, alpha = 0.5, instantaneous 100 B/s, average 50.
        meter.update(5_000_000, 500);
        assert_eq!(meter.average_rate(), 50.0);
        assert_eq!(meter.get_average_rate(5_000_000), 50);
        // dt = 1 s, alpha = 0.1, instantaneous 100 B/s, average 55.
        meter.update(6_000_000, 100);
        assert_eq!(meter.average_rate(), 55.0);
        assert_eq!(meter.get_average_rate(6_000_000), 55);
    }

    #[test]
    fn average_rate_meter_keeps_bytes_until_time_advances() {
        let mut meter = AverageRateMeter::new(Duration::from_secs(10));
        meter.update(1_000_000, 10); // dt 1 s: 10 B/s * 0.1 = 1
        assert_eq!(meter.average_rate(), 1.0);
        meter.update(1_000_000, 5); // same time: unaccounted
        meter.update(2_000_000, 0); // dt 1 s, 5 bytes: 5 * 0.1 + 1 * 0.9 = 1.4
        assert!((meter.average_rate() - 1.4).abs() < 1e-9, "{}", meter.average_rate());
        assert_eq!(meter.get_average_rate(2_000_000), 1);
    }

    #[test]
    fn average_rate_meter_long_gap_uses_time_constant() {
        let mut meter = AverageRateMeter::new(Duration::from_secs(10));
        // dt = 20 s > 10 s: 100 bytes / 10 s, not / 20 s.
        meter.update(20_000_000, 100);
        assert_eq!(meter.average_rate(), 10.0);
    }

    #[test]
    fn average_rate_meter_time_constant_is_settable() {
        let mut meter = AverageRateMeter::with_default_time_constant();
        assert_eq!(meter.time_constant(), Duration::from_secs(10));
        meter.set_time_constant(Duration::from_secs(1));
        meter.update(500_000, 100); // dt 0.5 s, alpha 0.5, rate 200 -> 100
        assert_eq!(meter.average_rate(), 100.0);
    }

    #[test]
    fn token_bucket_starts_full_and_caps_at_burst() {
        let mut bucket = TokenBucket::new(1000, 2);
        assert_eq!(bucket.tokens(), 1000);
        bucket.process(0, &[]);
        assert_eq!(bucket.tokens(), 1000);
        bucket.process(1_000_000, &[]);
        assert_eq!(bucket.tokens(), 2000);
        bucket.process(2_000_000, &[]);
        assert_eq!(bucket.tokens(), 2000);
    }

    #[test]
    fn token_bucket_clamps_a_long_gap_to_one_second() {
        let mut bucket = TokenBucket::new(1000, 10);
        bucket.process(10_000_000, &[]);
        assert_eq!(bucket.tokens(), 2000);
    }

    #[test]
    fn token_bucket_does_not_refill_backwards() {
        let mut bucket = TokenBucket::new(1000, 10);
        bucket.process(5_000_000, &[]);
        assert_eq!(bucket.tokens(), 2000); // 1000 + 1 s capped refill
        bucket.process(1_000_000, &[]); // time goes backwards: no refill
        assert_eq!(bucket.tokens(), 2000);
    }

    #[test]
    fn allocation_goes_shortest_first() {
        let mut bucket = TokenBucket::new(100, 1);
        let permitted = bucket.process(0, &[10, 100, 50]);
        // 100/3 = 33 -> the 10-byte op gets 10; 90/2 = 45 -> 50 gets 45;
        // 45/1 = 45 -> 100 gets 45.
        assert_eq!(permitted, vec![10, 45, 45]);
        assert_eq!(bucket.tokens(), 0);
    }

    #[test]
    fn unused_tokens_come_back_on_the_next_refill() {
        let mut bucket = TokenBucket::new(100, 1);
        let permitted = bucket.process(0, &[10]);
        assert_eq!(permitted, vec![10]);
        assert_eq!(bucket.tokens(), 90);
        bucket.return_unused_tokens(6);
        bucket.process(0, &[]);
        assert_eq!(bucket.tokens(), 96);
    }

    #[test]
    fn sub_granularity_limits_accumulate_elapsed_time() {
        let mut bucket = TokenBucket::new(1, 1);
        assert_eq!(bucket.process(0, &[1]), vec![1]);
        assert_eq!(bucket.process(50_000, &[1]), vec![0]);
        assert_eq!(bucket.process(100_000, &[1]), vec![0]);
        assert_eq!(bucket.process(1_000_000, &[1]), vec![1]);
    }

    #[test]
    fn zero_limit_permits_everything() {
        let mut bucket = TokenBucket::new(0, 1);
        assert_eq!(bucket.process(0, &[5, 500]), vec![5, 500]);
    }

    #[test]
    fn rate_limiting_group_configuration() {
        let mut group = RateLimitingGroup::new(100, 200, 3);
        assert_eq!(group.get_upload_limit(), 100);
        assert_eq!(group.get_download_limit(), 200);
        assert_eq!(group.burstiness_in_seconds(), 3);
        assert_eq!(group.granularity(), Duration::from_millis(50));
        group.set_upload_limit(10);
        group.set_download_limit(20);
        assert_eq!(group.get_upload_limit(), 10);
        assert_eq!(group.get_download_limit(), 20);
        assert_eq!(group.upload_bucket().tokens(), 10);
        assert_eq!(group.download_bucket().tokens(), 20);
    }

    #[test]
    fn hooks_share_limits_and_return_unused_tokens() {
        let mut group = RateLimitingGroup::new(100, 200, 1);
        let hooks = group.hooks();
        assert_eq!(hooks.acquire_read(500), 200);
        // The whole burst was handed out; returning unused bytes restores them.
        hooks.cancel_read(200);
        assert_eq!(hooks.acquire_read(500), 200);
        hooks.complete_read(200, 50);
        assert!(group.get_actual_download_rate(now_micros()) > 0);
        // Changing the limit is visible through the already-installed handle.
        group.set_upload_limit(1000);
        assert_eq!(hooks.acquire_write(50), 50);
        assert_eq!(group.get_upload_limit(), 1000);
    }

    #[test]
    fn rate_limiting_group_measures_rates() {
        let mut group = RateLimitingGroup::new(1000, 1000, 1);
        group.set_actual_rate_time_constant(Duration::from_secs(10));
        group.update_upload(5_000_000, 500);
        assert_eq!(group.get_actual_upload_rate(5_000_000), 50);
        // The download meter saw nothing.
        assert_eq!(group.get_actual_download_rate(5_000_000), 0);
    }
}
