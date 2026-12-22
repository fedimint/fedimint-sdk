/// Marker that only this crate can implement, sealing
/// [`OperationState`](super::OperationState) and
/// [`OperationDetails`](super::OperationDetails).
pub trait Sealed {}
