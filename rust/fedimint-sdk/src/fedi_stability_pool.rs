//! Fedi's stability pool module, and what this crate offers on the federations that run it.

use std::sync::Arc;

use crate::federation::FederationInner;

pub(crate) mod multispend;

pub use multispend::Multispend;

/// The stability pool's module kind: `stability_pool_common::KIND`, which is not a `const`
/// string.
pub(crate) const MODULE_KIND: &str = "multi_sig_stability_pool";

/// Fedi's stability pool on one federation.
///
/// Obtained from [`Federation::fedi_stability_pool`](crate::Federation::fedi_stability_pool),
/// which returns `None` unless the federation runs the module. What it offers is reached from
/// here: [`multispend`](FediStabilityPool::multispend), accounts a group's members pay out of
/// together.
#[derive(Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct FediStabilityPool {
    federation: Arc<FederationInner>,
}

impl core::fmt::Debug for FediStabilityPool {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FediStabilityPool")
            .field("federation", &self.federation.id)
            .finish()
    }
}

impl FediStabilityPool {
    /// Wraps the federation. Handed out by `Federation::fedi_stability_pool`.
    pub(crate) fn new(federation: Arc<FederationInner>) -> FediStabilityPool {
        FediStabilityPool { federation }
    }

    /// The multispend facade: accounts held by a group, paid out of with the approval of enough
    /// of its members.
    pub fn multispend(&self) -> Multispend {
        Multispend::new(self.federation.clone())
    }
}
