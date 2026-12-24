/// Receives every URL whose decoded form differs from the original.
pub trait Observer {
    /// `false` lets the decoder skip collecting change payloads; the check is monomorphized away.
    const ENABLED: bool = true;

    /// Called once per changed URL with the original and decoded URL bytes.
    fn on_change(&mut self, original: &[u8], decoded: &[u8]);
}

/// Observer that ignores all changes; selected paths compile to no observer work.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoOpObserver;

impl Observer for NoOpObserver {
    const ENABLED: bool = false;

    #[inline(always)]
    fn on_change(&mut self, _: &[u8], _: &[u8]) {}
}
