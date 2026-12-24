//! Loopback ports for the processes that a test starts.

use std::net::TcpListener;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, Ordering};

/// The range is below the ephemeral ports of Linux and macOS, so neither an outgoing connection nor
/// a bind to port 0 can take a port between its reservation and its use.
const FIRST: u16 = 20_000;
const COUNT: u16 = 12_000;

/// Returns a free loopback port that this test binary has not handed out before.
///
/// The process id picks the start, so test binaries that run at the same time rarely meet.
pub(crate) fn free_port() -> u16 {
    static NEXT: OnceLock<AtomicU16> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let start = std::process::id().wrapping_mul(97) % u32::from(COUNT);
        AtomicU16::new(u16::try_from(start).unwrap_or(0))
    });
    (0..COUNT)
        .map(|_| FIRST + next.fetch_add(1, Ordering::Relaxed) % COUNT)
        .find(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .unwrap_or(FIRST)
}
