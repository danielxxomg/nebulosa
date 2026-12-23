//! Global monotonic 64-bit positive ID generator shared across all application services.

use std::sync::atomic::{AtomicI64, Ordering};

const MAX_TIMESTAMP_MS: i64 = (1_i64 << 46) - 1;
const SEQUENCE_SHIFT: u32 = 16;

static GLOBAL_ID_SEQ: AtomicI64 = AtomicI64::new(0);

/// Returns a globally unique, strictly monotonic positive identifier that fits
/// losslessly inside a signed `i64` (Turso/Postgres `BIGINT`).
///
/// Combines `now_ms << 16` (supporting 65,536 IDs/ms before borrowing into the next
/// millisecond) with a single process-wide [`AtomicI64`] compare-and-swap loop so
/// concurrent services never collide within the same millisecond or on clock rollback.
#[must_use]
pub fn next_monotonic_id(now_ms: i64) -> u64 {
    let ts = now_ms.clamp(0, MAX_TIMESTAMP_MS);
    let base = ts << SEQUENCE_SHIFT;
    let mut prev = GLOBAL_ID_SEQ.load(Ordering::Acquire);
    loop {
        let candidate = if prev >= base {
            prev.saturating_add(1)
        } else {
            base
        }
        .max(1);
        match GLOBAL_ID_SEQ.compare_exchange_weak(
            prev,
            candidate,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return candidate.cast_unsigned(),
            Err(current) => prev = current,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn next_monotonic_id_is_strictly_increasing_and_fits_in_positive_i64() {
        let mut seen = BTreeSet::new();
        let mut prev = 0_u64;

        for ts in [
            0_i64,
            0,
            -50,
            1_700_000_000_000,
            1_700_000_000_000,
            1_699_999_999_000,
        ] {
            let id = next_monotonic_id(ts);
            assert!(id > prev, "expected {id} > {prev} for ts={ts}");
            assert!(id <= i64::MAX.cast_unsigned());
            assert!(seen.insert(id));
            prev = id;
        }
    }
}
