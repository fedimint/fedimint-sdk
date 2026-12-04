//! The FFI adapters of Fedi's stability pool and its multispend facade.

use std::sync::Arc;

use super::ffi_operation;
use crate::{
    Amount, AnyOperation, Approval, Federation, FediStabilityPool, MemberKey, Multispend,
    MultispendAccount, MultispendAccountId, MultispendDepositDetails, MultispendDepositState,
    MultispendSweepDetails, MultispendSweepState, MultispendTransferDetails,
    MultispendTransferState, Policy, Proposal, Result,
};

uniffi::custom_type!(MemberKey, String, {
    lower: |key| key.to_string(),
    try_lift: |s| s.parse::<MemberKey>().map_err(Into::into),
});

uniffi::custom_type!(MultispendAccountId, String, {
    lower: |id| id.to_string(),
    try_lift: |s| s.parse::<MultispendAccountId>().map_err(Into::into),
});

// The UniFFI view of `Federation::fedi_stability_pool`, under its real name but a different Rust
// identifier so it can wrap the object in `Arc`, as `ffi/federation.rs` does for the facades. In a
// block of its own because it is behind the `fedi-stability-pool` feature.
#[uniffi::export]
impl Federation {
    /// See [`Federation::fedi_stability_pool`].
    #[uniffi::method(name = "fedi_stability_pool")]
    pub fn ffi_fedi_stability_pool(&self) -> Option<Arc<FediStabilityPool>> {
        self.fedi_stability_pool().map(Arc::new)
    }
}

// `FediStabilityPool::multispend`, wrapped in `Arc` the same way.
#[uniffi::export]
impl FediStabilityPool {
    /// See [`FediStabilityPool::multispend`].
    #[uniffi::method(name = "multispend")]
    pub fn ffi_multispend(&self) -> Arc<Multispend> {
        Arc::new(self.multispend())
    }
}

// The downcasts to the three multispend operations, as `ffi/operation.rs` has them for the other
// kinds.
#[uniffi::export]
impl AnyOperation {
    /// See [`AnyOperation::as_multispend_deposit`].
    #[uniffi::method(name = "as_multispend_deposit")]
    pub fn ffi_as_multispend_deposit(&self) -> Option<Arc<MultispendDepositOperation>> {
        self.as_multispend_deposit().map(|op| Arc::new(op.into()))
    }

    /// See [`AnyOperation::as_multispend_transfer`].
    #[uniffi::method(name = "as_multispend_transfer")]
    pub fn ffi_as_multispend_transfer(&self) -> Option<Arc<MultispendTransferOperation>> {
        self.as_multispend_transfer().map(|op| Arc::new(op.into()))
    }

    /// See [`AnyOperation::as_multispend_sweep`].
    #[uniffi::method(name = "as_multispend_sweep")]
    pub fn ffi_as_multispend_sweep(&self) -> Option<Arc<MultispendSweepOperation>> {
        self.as_multispend_sweep().map(|op| Arc::new(op.into()))
    }
}

// The UniFFI view of `Multispend::account`/`deposit`/`execute`/`sweep`, under their real names but
// different Rust identifiers: `account` takes its policy, a record, by reference, which a binding
// hands over by value; `execute` takes a slice of approvals, which crosses as a list of shared
// handles; and the other three return the generic `Operation<S>`, which cannot cross at all. The
// rest of the facade needs no adapter and keeps the export attribute in `multispend.rs`.
#[cfg_attr(not(target_family = "wasm"), uniffi::export(async_runtime = "tokio"))]
#[cfg_attr(target_family = "wasm", uniffi::export)]
impl Multispend {
    /// See [`Multispend::account`].
    #[uniffi::method(name = "account")]
    pub fn ffi_account(&self, policy: Policy) -> Result<MultispendAccount> {
        self.account(&policy)
    }

    /// See [`Multispend::deposit`].
    #[uniffi::method(name = "deposit")]
    pub async fn ffi_deposit(
        &self,
        account: &MultispendAccount,
        amount: Amount,
    ) -> Result<MultispendDepositOperation> {
        Ok(self.deposit(account, amount).await?.into())
    }

    /// See [`Multispend::execute`].
    #[uniffi::method(name = "execute")]
    pub async fn ffi_execute(
        &self,
        proposal: &Proposal,
        approvals: Vec<Arc<Approval>>,
    ) -> Result<MultispendTransferOperation> {
        let approvals: Vec<Approval> = approvals
            .iter()
            .map(|approval| (**approval).clone())
            .collect();
        Ok(self.execute(proposal, &approvals).await?.into())
    }

    /// See [`Multispend::sweep`].
    #[uniffi::method(name = "sweep")]
    pub async fn ffi_sweep(&self) -> Result<Option<Arc<MultispendSweepOperation>>> {
        Ok(self.sweep().await?.map(|op| Arc::new(op.into())))
    }
}

// The UniFFI views of the three multispend `Operation<S>`s: `Operation<S>` is generic and UniFFI
// objects cannot be, so `ffi_operation!` monomorphises one newtype object per state, forwarding
// every method to the real handle. See that macro's documentation in `ffi/operation.rs`.
ffi_operation!(
    MultispendDepositOperation,
    MultispendDepositOperationUpdates,
    MultispendDepositState,
    details: MultispendDepositDetails
);
ffi_operation!(
    MultispendTransferOperation,
    MultispendTransferOperationUpdates,
    MultispendTransferState,
    details: MultispendTransferDetails
);
ffi_operation!(
    MultispendSweepOperation,
    MultispendSweepOperationUpdates,
    MultispendSweepState,
    details: MultispendSweepDetails
);
