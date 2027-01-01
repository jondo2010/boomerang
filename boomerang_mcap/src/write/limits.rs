//! A hard file extent bound and early warnings for orderly shutdown.
use super::*;
use boomerang_replay::streaming::StoragePressure;

#[derive(Default)]
pub(super) struct Limits {
    pub cap: Option<u64>,
    pub floor: u64,
    next_probe: u64,
    last_pending: u64,
    available: u64,
}

impl Limits {
    pub fn start(&mut self, directory: &Path) -> Result<()> {
        if self.floor != 0 {
            self.available = fs2::available_space(directory)?;
            ensure!(
                self.available > self.floor,
                "insufficient free space for recording"
            );
        }
        Ok(())
    }

    pub fn pressure(
        &mut self,
        directory: &Path,
        extent: u64,
        pending: u64,
        queue: usize,
    ) -> Result<Option<StoragePressure>> {
        // The queue includes the in-flight event. Allow another queue for
        // admitted work and 1 MiB for completion metadata and stop requests.
        let reserve = pending
            .saturating_add((queue as u64).saturating_mul(2))
            .saturating_add(1 << 20);
        if self
            .cap
            .is_some_and(|cap| cap.saturating_sub(extent) <= reserve)
        {
            return Ok(Some(StoragePressure::FileLimit));
        }
        if self.floor != 0 {
            // Compressed chunks accumulate in memory before the file grows.
            if extent >= self.next_probe || pending.abs_diff(self.last_pending) >= 1 << 20 {
                self.last_pending = pending;
                self.available = fs2::available_space(directory)?;
                self.next_probe = extent.saturating_add(1 << 20);
            }
            if self.available.saturating_sub(self.floor) <= reserve.saturating_add(1 << 20) {
                return Ok(Some(StoragePressure::FreeSpace));
            }
        }
        Ok(None)
    }
}

#[test]
fn pressure_accounts_for_pending_writes_and_the_volume_floor() -> Result<()> {
    let mut limits = Limits {
        floor: 512 << 20,
        next_probe: 1024,
        available: (517 << 20) + 2048,
        last_pending: 3 << 20,
        ..Default::default()
    };
    let path = Path::new(".");
    assert_eq!(limits.pressure(path, 8, (3 << 20) - 1, 1024)?, None);
    assert_eq!(
        limits.pressure(path, 8, 3 << 20, 1024)?,
        Some(StoragePressure::FreeSpace)
    );
    Ok(())
}
