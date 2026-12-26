//! The SDK's own records, and the byte layout that lets many federations share one store.
//!
//! The root keyspace is split by a one-byte tag:
//!
//! ```text
//! 0x00                              the SDK's own records (this module)
//! 0x01 ++ <32-byte federation id>   one federation's namespace, handed to fedimint-client
//! ```
//!
//! Both are fixed width, which matters because `Database::with_prefix` concatenates bytes with no
//! length delimiter: a variable-width tag could make one federation's keyspace start inside
//! another's. Inside a federation's namespace the SDK owns `0xb0..=0xcf`, which upstream reserves
//! for embedders; the operation records at `0xb0` arrive with the operation infrastructure.
//!
//! Every read and write here goes through the *raw* transaction ops. The typed ones
//! (`get_value`, `insert_entry`, `commit_tx`) call `.expect(..)` on a backend failure and on a
//! decode failure, and this crate reports storage trouble as `ErrorCode::Storage` rather than
//! taking the host application down with it.

use std::collections::BTreeMap;

use fedimint_core::config::FederationId;
use fedimint_core::db::{
    Committable, Database, DatabaseKey, DatabaseKeyPrefix, DatabaseLookup, DatabaseRecord,
    DatabaseTransaction, DatabaseValue, IDatabaseTransactionOpsCore,
};
use fedimint_core::encoding::{Decodable, DecodeError, Encodable};
use fedimint_core::invite_code::InviteCode;
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::util::FmtCompact as _;
use fedimint_core::{impl_db_lookup, impl_db_record};
use futures::StreamExt;

use crate::{Capabilities, Error, ErrorCode, Network, Result};

/// The tag the SDK's own records live under.
pub(crate) const SDK_NAMESPACE_TAG: u8 = 0x00;

/// The tag every federation namespace starts with.
pub(crate) const FEDERATION_NAMESPACE_TAG: u8 = 0x01;

/// The prefix `fedimint-client` is handed for the federation `id`.
pub(crate) fn federation_prefix(id: &FederationId) -> [u8; 33] {
    let mut prefix = [0u8; 33];
    prefix[0] = FEDERATION_NAMESPACE_TAG;
    prefix[1..].copy_from_slice(id.0.as_ref());
    prefix
}

/// The prefix the SDK's own records live under.
pub(crate) fn sdk_prefix() -> [u8; 1] {
    [SDK_NAMESPACE_TAG]
}

/// The record kinds inside the SDK's own namespace.
#[repr(u8)]
#[derive(Debug, Clone, Copy)]
pub(crate) enum SdkDbPrefix {
    /// The one seed record an instance has.
    Seed = 0x01,
    /// One row per federation the storage remembers, in any state.
    Federation = 0x02,
    /// One row per federation that was joined with `Sdk::recover`, naming its current attempt.
    Recovery = 0x03,
    /// Configuration metadata for a federation, stored separately to not break schema.
    ConfigMeta = 0x04,
}

/// The key of the single seed record.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct SeedKey;

/// Query prefix for [`SeedKey`], so the seed shows up in a full scan.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct SeedKeyPrefix;

/// The instance's BIP-39 phrase, stored as the words joined by single spaces.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct SeedRecord {
    pub(crate) phrase: String,
}

impl_db_record!(
    key = SeedKey,
    value = SeedRecord,
    db_prefix = SdkDbPrefix::Seed
);
impl_db_lookup!(key = SeedKey, query_prefix = SeedKeyPrefix);

/// The key of one federation's registry row.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct FederationKey(pub(crate) FederationId);

/// Query prefix for every [`FederationKey`].
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct FederationKeyPrefix;

/// What the storage remembers about a federation's place in the lifecycle.
///
/// This is deliberately narrower than the public `FederationStatus`: quarantine and recovery are
/// facts about a running instance, not about the storage, and must not survive a restart as
/// anything other than "reopen this one and see".
// The `Encodable`/`Decodable` pair below is hand-written to keep the stored format: one `u8` tag
// per variant, so a stored row is one byte and an unknown tag is rejected rather than guessed at.
// The enum derives write a `u64` variant index followed by the variant's fields as a
// length-prefixed byte string, two bytes for a variant without fields, which rows already on disk
// do not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoredStatus {
    /// A join was committed but the client state was not finished being written.
    ///
    /// The next open wipes the namespace and redoes the join from `invite`: no value can exist
    /// there yet, because the caller never received a handle to receive with.
    Joining,
    /// Reopen this federation on every build.
    Open,
    /// Left alone deliberately with `close_federation`; later builds do not reopen it.
    Closed,
    /// An erase is committed and owed. Never opened again, never resurrected.
    Forgetting,
}

impl Encodable for StoredStatus {
    fn consensus_encode<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        let tag: u8 = match self {
            StoredStatus::Joining => 0,
            StoredStatus::Open => 1,
            StoredStatus::Closed => 2,
            StoredStatus::Forgetting => 3,
        };
        tag.consensus_encode(writer)
    }
}

impl Decodable for StoredStatus {
    fn consensus_decode_partial<D: std::io::Read>(
        d: &mut D,
        modules: &ModuleDecoderRegistry,
    ) -> std::result::Result<StoredStatus, DecodeError> {
        match u8::consensus_decode_partial(d, modules)? {
            0 => Ok(StoredStatus::Joining),
            1 => Ok(StoredStatus::Open),
            2 => Ok(StoredStatus::Closed),
            3 => Ok(StoredStatus::Forgetting),
            _ => Err(DecodeError::from_str("unknown StoredStatus tag")),
        }
    }
}

/// The capability set of the last configuration that validated.
///
/// A storable mirror of the public `Capabilities`: the public type must not carry an upstream
/// encoding trait, and this one must not grow a field without a storage format decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct StoredCapabilities {
    pub(crate) ecash: bool,
    pub(crate) lightning: bool,
    pub(crate) onchain: bool,
}

impl From<Capabilities> for StoredCapabilities {
    fn from(capabilities: Capabilities) -> StoredCapabilities {
        StoredCapabilities {
            ecash: capabilities.ecash,
            lightning: capabilities.lightning,
            onchain: capabilities.onchain,
        }
    }
}

impl From<StoredCapabilities> for Capabilities {
    fn from(stored: StoredCapabilities) -> Capabilities {
        Capabilities {
            ecash: stored.ecash,
            lightning: stored.lightning,
            onchain: stored.onchain,
            // Not stored: it depends on the build as well as on the configuration, and
            // `Federation::capabilities` fills it in.
            #[cfg(feature = "multisig")]
            multisig: false,
        }
    }
}

/// The Bitcoin network of the last configuration that validated.
///
/// A storable mirror of the public `Network`, for the same reason as [`StoredCapabilities`].
// Hand-written codecs, for the same reason as `StoredStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoredNetwork {
    Bitcoin,
    Testnet,
    Testnet4,
    Signet,
    Regtest,
}

impl Encodable for StoredNetwork {
    fn consensus_encode<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<()> {
        let tag: u8 = match self {
            StoredNetwork::Bitcoin => 0,
            StoredNetwork::Testnet => 1,
            StoredNetwork::Testnet4 => 2,
            StoredNetwork::Signet => 3,
            StoredNetwork::Regtest => 4,
        };
        tag.consensus_encode(writer)
    }
}

impl Decodable for StoredNetwork {
    fn consensus_decode_partial<D: std::io::Read>(
        d: &mut D,
        modules: &ModuleDecoderRegistry,
    ) -> std::result::Result<StoredNetwork, DecodeError> {
        match u8::consensus_decode_partial(d, modules)? {
            0 => Ok(StoredNetwork::Bitcoin),
            1 => Ok(StoredNetwork::Testnet),
            2 => Ok(StoredNetwork::Testnet4),
            3 => Ok(StoredNetwork::Signet),
            4 => Ok(StoredNetwork::Regtest),
            _ => Err(DecodeError::from_str("unknown StoredNetwork tag")),
        }
    }
}

impl From<Network> for StoredNetwork {
    fn from(network: Network) -> StoredNetwork {
        match network {
            Network::Bitcoin => StoredNetwork::Bitcoin,
            Network::Testnet => StoredNetwork::Testnet,
            Network::Testnet4 => StoredNetwork::Testnet4,
            Network::Signet => StoredNetwork::Signet,
            Network::Regtest => StoredNetwork::Regtest,
            // `Network` is `#[non_exhaustive]` for the sake of future test networks, but that
            // attribute does nothing inside the defining crate: this match is already exhaustive
            // here, so a catch-all arm would be an unreachable pattern and fail `-D warnings`. A
            // variant added without a storage decision breaks this match at compile time, which
            // is exactly where it should break.
        }
    }
}

impl From<StoredNetwork> for Network {
    fn from(stored: StoredNetwork) -> Network {
        match stored {
            StoredNetwork::Bitcoin => Network::Bitcoin,
            StoredNetwork::Testnet => Network::Testnet,
            StoredNetwork::Testnet4 => Network::Testnet4,
            StoredNetwork::Signet => Network::Signet,
            StoredNetwork::Regtest => Network::Regtest,
        }
    }
}

/// Everything the SDK knows about a federation without opening it.
///
/// It is what `stored_federations`, `federation_status` and the descriptive accessors on a closed
/// `Federation` answer from, which is why the whole of the last configuration that validated is
/// snapshotted here rather than derived from a live client.
///
/// `Debug` is hand-written and redacts the invite code: upstream's derived `Debug` prints every
/// part of it, `api_secret` included, and this record is reachable from the `Debug` of every
/// handle that holds it.
#[derive(Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct FederationRecord {
    /// Stored as the upstream type rather than its string form, so a row that decodes at all
    /// always yields an invite code and `Federation::invite_code` cannot fail.
    pub(crate) invite: InviteCode,
    pub(crate) network: StoredNetwork,
    pub(crate) status: StoredStatus,
    pub(crate) capabilities: StoredCapabilities,
    /// `1` or `2`, or `None` for a federation whose modules declare no generation at all.
    pub(crate) generation: Option<u8>,
    pub(crate) name: Option<String>,
}

impl core::fmt::Debug for FederationRecord {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FederationRecord")
            .field("invite", &"<redacted>")
            .field("network", &self.network)
            .field("status", &self.status)
            .field("capabilities", &self.capabilities)
            .field("generation", &self.generation)
            .field("name", &self.name)
            .finish()
    }
}

/// The key of one federation's configuration metadata.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct ConfigMetaKey(pub(crate) FederationId);

/// Query prefix for every [`ConfigMetaKey`].
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct ConfigMetaKeyPrefix;

/// Configuration metadata for one federation.
#[derive(Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct ConfigMetaRecord(pub(crate) BTreeMap<String, String>);

impl core::fmt::Debug for ConfigMetaRecord {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConfigMetaRecord")
            .field("meta", &self.0)
            .finish()
    }
}

impl_db_record!(
    key = FederationKey,
    value = FederationRecord,
    db_prefix = SdkDbPrefix::Federation,
);
impl_db_lookup!(key = FederationKey, query_prefix = FederationKeyPrefix);

/// The key of one federation's recovery record.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct RecoveryKey(pub(crate) FederationId);

/// Every recovery record in the instance.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct RecoveryKeyPrefix;

/// Which attempt is the federation's current one.
///
/// Present from the moment `Sdk::recover` commits its join for the rest of the federation's
/// life, so that a completed recovery keeps reporting `Done`; absent for a federation joined
/// with `Sdk::join`, which is how `Sdk::recovery_status` tells the two apart.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct RecoveryRecord {
    /// The operation record, in the federation's namespace, that tracks the current attempt.
    pub(crate) attempt: fedimint_core::core::OperationId,
}

impl_db_record!(
    key = RecoveryKey,
    value = RecoveryRecord,
    db_prefix = SdkDbPrefix::Recovery,
);
impl_db_lookup!(key = RecoveryKey, query_prefix = RecoveryKeyPrefix);

impl_db_record!(
    key = ConfigMetaKey,
    value = ConfigMetaRecord,
    db_prefix = SdkDbPrefix::ConfigMeta,
);
impl_db_lookup!(key = ConfigMetaKey, query_prefix = ConfigMetaKeyPrefix);

/// Outcome of reading and decoding one record when callers must distinguish a backend storage
/// failure (`Err`) from a present record whose bytes cannot be decoded.
pub(crate) enum RawRecord<T> {
    Absent,
    Decoded(T),
    Unreadable(Error),
}

/// Reads raw bytes for one record and decodes them, preserving the distinction between a
/// storage backend error (`Err`) and present-but-undecodable bytes (`RawRecord::Unreadable`).
pub(crate) async fn read_raw_record<K, Cap>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    key: &K,
) -> Result<RawRecord<K::Value>>
where
    K: DatabaseRecord,
    Cap: Send,
{
    let key_bytes = key.to_bytes();
    let Some(value_bytes) = read_raw(dbtx, &key_bytes).await? else {
        return Ok(RawRecord::Absent);
    };
    Ok(
        match K::Value::from_bytes(&value_bytes, &ModuleDecoderRegistry::default()) {
            Ok(value) => RawRecord::Decoded(value),
            Err(err) => RawRecord::Unreadable(Error::new(
                ErrorCode::Storage,
                format!("unreadable record: {}", err.fmt_compact()),
            )),
        },
    )
}

/// Reads one record, reporting a backend or decode failure instead of panicking.
///
/// `Cap: Send` on all four helpers is upstream's bound, not a choice: the raw transaction ops are
/// only implemented for a `DatabaseTransaction` whose capability marker is `Send`.
pub(crate) async fn read<K, Cap>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    key: &K,
) -> Result<Option<K::Value>>
where
    K: DatabaseRecord,
    Cap: Send,
{
    match read_raw_record(dbtx, key).await? {
        RawRecord::Absent => Ok(None),
        RawRecord::Decoded(value) => Ok(Some(value)),
        RawRecord::Unreadable(err) => Err(err),
    }
}

/// Reads raw bytes, so a caller that has to tell "absent" from "unusable" can.
pub(crate) async fn read_raw<Cap>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    key_bytes: &[u8],
) -> Result<Option<Vec<u8>>>
where
    Cap: Send,
{
    dbtx.raw_get_bytes(key_bytes).await.map_err(backend_error)
}

/// Walks raw entries under `prefix`, decoding each key and passing `(key, value_bytes)` to `map`.
async fn collect_by_prefix<P, Cap, T>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    prefix: &P,
    decoders: &ModuleDecoderRegistry,
    mut map: impl FnMut(<P::Record as DatabaseRecord>::Key, &[u8]) -> Result<T>,
) -> Result<Vec<T>>
where
    P: DatabaseLookup,
    Cap: Send,
{
    let prefix_bytes = DatabaseKeyPrefix::to_bytes(prefix);
    let mut stream = dbtx
        .raw_find_by_prefix(&prefix_bytes)
        .await
        .map_err(backend_error)?;
    let mut items = Vec::new();
    while let Some((key_bytes, value_bytes)) = stream.next().await {
        let key = <P::Record as DatabaseRecord>::Key::from_bytes(&key_bytes, decoders).map_err(
            |err| {
                Error::new(
                    ErrorCode::Internal,
                    format!("unreadable key: {}", err.fmt_compact()),
                )
            },
        )?;
        items.push(map(key, &value_bytes)?);
    }
    Ok(items)
}

/// Reads every key matching `prefix`, reporting a backend or decode failure instead of panicking.
pub(crate) async fn read_keys_by_prefix<P, Cap>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    prefix: &P,
    decoders: &ModuleDecoderRegistry,
) -> Result<Vec<<P::Record as DatabaseRecord>::Key>>
where
    P: DatabaseLookup,
    Cap: Send,
{
    collect_by_prefix(dbtx, prefix, decoders, |key, _| Ok(key)).await
}

/// Reads every key/value entry matching `prefix`, reporting a backend failure as `Storage` and a
/// decode failure as `Internal` instead of panicking.
pub(crate) async fn read_entries_by_prefix<P, Cap>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    prefix: &P,
    decoders: &ModuleDecoderRegistry,
) -> Result<
    Vec<(
        <P::Record as DatabaseRecord>::Key,
        <P::Record as DatabaseRecord>::Value,
    )>,
>
where
    P: DatabaseLookup,
    Cap: Send,
{
    collect_by_prefix(dbtx, prefix, decoders, |key, value_bytes| {
        let value = <P::Record as DatabaseRecord>::Value::from_bytes(value_bytes, decoders)
            .map_err(|err| {
                Error::new(
                    ErrorCode::Internal,
                    format!("unreadable record: {}", err.fmt_compact()),
                )
            })?;
        Ok((key, value))
    })
    .await
}

/// Writes one record.
pub(crate) async fn write<K, Cap>(
    dbtx: &mut DatabaseTransaction<'_, Cap>,
    key: &K,
    value: &K::Value,
) -> Result<()>
where
    K: DatabaseRecord,
    Cap: Send,
{
    dbtx.raw_insert_bytes(&key.to_bytes(), &value.to_bytes())
        .await
        .map(|_| ())
        .map_err(backend_error)
}

/// Removes one record.
pub(crate) async fn remove<K, Cap>(dbtx: &mut DatabaseTransaction<'_, Cap>, key: &K) -> Result<()>
where
    K: DatabaseRecord,
    Cap: Send,
{
    dbtx.raw_remove_entry(&key.to_bytes())
        .await
        .map(|_| ())
        .map_err(backend_error)
}

/// Commits, reporting a failure instead of panicking the way `commit_tx` does.
pub(crate) async fn commit(dbtx: DatabaseTransaction<'_, Committable>) -> Result<()> {
    dbtx.commit_tx_result().await.map_err(backend_error)
}

/// Whether the store holds no byte this SDK could have written.
///
/// This is the emptiness proof `SdkBuilder::build` needs before it may establish a seed. It scans
/// the whole root keyspace rather than looking for particular records, because "no seed" must
/// never be read as "fresh storage".
pub(crate) async fn is_empty(db: &Database) -> Result<bool> {
    let mut dbtx = db.begin_transaction_nc().await;
    let mut entries = dbtx.raw_find_by_prefix(&[]).await.map_err(backend_error)?;
    Ok(entries.next().await.is_none())
}

/// The registry row for `id`, if the storage has one.
pub(crate) async fn read_federation(
    db: &Database,
    id: &FederationId,
) -> Result<Option<FederationRecord>> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction_nc().await;
    read(&mut dbtx, &FederationKey(*id)).await
}

/// Writes the registry row for `id`, durably, before it becomes observable.
pub(crate) async fn write_federation(
    db: &Database,
    id: &FederationId,
    record: &FederationRecord,
) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    write(&mut dbtx, &FederationKey(*id), record).await?;
    commit(dbtx).await
}

/// The recovery record for `id`, if this instance ever called `Sdk::recover` on it.
pub(crate) async fn read_recovery(
    db: &Database,
    id: &FederationId,
) -> Result<Option<RecoveryRecord>> {
    match read_recovery_record(db, id).await? {
        RawRecord::Absent => Ok(None),
        RawRecord::Decoded(record) => Ok(Some(record)),
        RawRecord::Unreadable(err) => Err(err),
    }
}

/// Reads the recovery record for `id`, preserving the distinction between a backend failure and
/// undecodable bytes.
pub(crate) async fn read_recovery_record(
    db: &Database,
    id: &FederationId,
) -> Result<RawRecord<RecoveryRecord>> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction_nc().await;
    read_raw_record(&mut dbtx, &RecoveryKey(*id)).await
}

/// Writes the recovery record for `id`.
pub(crate) async fn write_recovery(
    db: &Database,
    id: &FederationId,
    record: &RecoveryRecord,
) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    write(&mut dbtx, &RecoveryKey(*id), record).await?;
    commit(dbtx).await
}

/// Removes the recovery record for `id`. Done by `SdkInner::finish_erase`.
pub(crate) async fn remove_recovery(db: &Database, id: &FederationId) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    remove(&mut dbtx, &RecoveryKey(*id)).await?;
    commit(dbtx).await
}

/// The federation row and its recovery record in one transaction: a recovery intent never
/// exists without the row that owns it, and a row `Sdk::recover` wrote never exists without
/// the intent.
pub(crate) async fn write_joining_with_recovery(
    db: &Database,
    id: &FederationId,
    federation: &FederationRecord,
    recovery: &RecoveryRecord,
    meta: BTreeMap<String, String>,
) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    write(&mut dbtx, &FederationKey(*id), federation).await?;
    write(&mut dbtx, &RecoveryKey(*id), recovery).await?;
    write(&mut dbtx, &ConfigMetaKey(*id), &ConfigMetaRecord(meta)).await?;
    commit(dbtx).await
}

/// Writes both the registry row and the config metadata for `id` atomically.
pub(crate) async fn write_federation_with_meta(
    db: &Database,
    id: &FederationId,
    record: &FederationRecord,
    meta: BTreeMap<String, String>,
) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    write(&mut dbtx, &FederationKey(*id), record).await?;
    write(&mut dbtx, &ConfigMetaKey(*id), &ConfigMetaRecord(meta)).await?;
    commit(dbtx).await
}

/// Removes the registry row for `id`. The last step of an erase.
pub(crate) async fn remove_federation(db: &Database, id: &FederationId) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    remove(&mut dbtx, &FederationKey(*id)).await?;
    remove(&mut dbtx, &ConfigMetaKey(*id)).await?;
    commit(dbtx).await
}

/// Reads the config metadata for `id`.
pub(crate) async fn read_config_meta(
    db: &Database,
    id: &FederationId,
) -> Result<BTreeMap<String, String>> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction_nc().await;
    let record = read(&mut dbtx, &ConfigMetaKey(*id)).await?;
    Ok(record.map(|r| r.0).unwrap_or_default())
}

/// Writes the config metadata for `id`.
pub(crate) async fn write_config_meta(
    db: &Database,
    id: &FederationId,
    meta: BTreeMap<String, String>,
) -> Result<()> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    write(&mut dbtx, &ConfigMetaKey(*id), &ConfigMetaRecord(meta)).await?;
    commit(dbtx).await
}

/// Every federation the storage remembers, in whatever state.
pub(crate) async fn list_federations(
    db: &Database,
) -> Result<Vec<(FederationId, FederationRecord)>> {
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction_nc().await;
    // Fully qualified: a concrete key type satisfies both the `DatabaseKeyPrefix` and the
    // `DatabaseValue` blanket impls, and each has a `to_bytes`/`from_bytes` of its own.
    let raw: Vec<(Vec<u8>, Vec<u8>)> = dbtx
        .raw_find_by_prefix(&DatabaseKeyPrefix::to_bytes(&FederationKeyPrefix))
        .await
        .map_err(backend_error)?
        .collect()
        .await;
    let decoders = ModuleDecoderRegistry::default();
    raw.into_iter()
        .map(|(key_bytes, value_bytes)| {
            let key = <FederationKey as DatabaseKey>::from_bytes(&key_bytes, &decoders).map_err(
                |err| {
                    Error::new(
                        ErrorCode::Storage,
                        format!("unreadable key: {}", err.fmt_compact()),
                    )
                },
            )?;
            let record = FederationRecord::from_bytes(&value_bytes, &decoders).map_err(|err| {
                Error::new(
                    ErrorCode::Storage,
                    format!("unreadable federation record: {}", err.fmt_compact()),
                )
            })?;
            Ok((key.0, record))
        })
        .collect()
}

/// Deletes exactly one federation's namespace and nothing else.
///
/// `raw_remove_by_prefix(&[])` on a prefixed database resolves to the parent's
/// `raw_remove_by_prefix(<that federation's prefix>)`, so this is bounded by construction rather
/// than by a range the caller has to get right.
pub(crate) async fn wipe_federation(db: &Database, id: &FederationId) -> Result<()> {
    let fed_db = db.with_prefix(federation_prefix(id).to_vec());
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_remove_by_prefix(&[])
        .await
        .map_err(backend_error)?;
    commit(dbtx).await
}

/// Maps a backend failure onto the retryable code. A store whose *contents* are wrong is a
/// different situation and never arrives here.
fn backend_error(err: fedimint_core::db::DatabaseError) -> Error {
    Error::new(
        ErrorCode::Storage,
        format!("storage backend failure: {}", err.fmt_compact()),
    )
}

/// The prefixes the SDK owns inside one federation's namespace.
///
/// A federation's namespace is the very database `fedimint-client` was handed, so these bytes
/// share a keyspace with the client's own records and must not collide with them.
//
// `fedimint-client/src/db.rs:75-90` reserves `0xb0` (`UserData`, "new users are
// encouraged to use this single prefix only") and `0xb1..=0xcf` ("allocated for historical and
// future external use") for embedders, and `fedimint-client/src/db.rs:105-122`
// (`verify_client_db_integrity_dbtx`) asserts that everything below `0xb0` is a prefix the
// client itself declares, so the boundary is enforced rather than conventional.
#[repr(u8)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum FederationDbPrefix {
    /// The per-operation SDK record, keyed by operation id.
    OperationRecord = 0xb0,
    /// The chronological index over those records, for paging activity newest first.
    OperationIndex = 0xb1,
    /// How far into the client's event log on-chain deposits have been given records.
    DepositCursor = 0xb2,
}

/// The key of one operation's SDK record.
///
/// Keyed on the upstream [`OperationId`](fedimint_core::core::OperationId) rather than the SDK's
/// own newtype, because the id is the client's and the SDK's record is a decoration over the
/// client's operation log entry with the same key.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct OperationRecordKey(pub(crate) fedimint_core::core::OperationId);

/// Every operation record in one federation.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct OperationRecordKeyPrefix;

/// What the SDK knows about one operation that the client's own log does not record.
///
/// The client's operation log is authoritative for an operation's existence and its module; this
/// record adds the SDK's reading of it: which of the SDK's kinds it is, when it was created, the
/// details record the creating call promised to persist, and the two facts that have to survive a
/// restart because no state carries them (the phase a phase-keyed mapping reads, and whether a
/// cancellation was asked for).
#[derive(Clone, PartialEq, Eq, Encodable, Decodable)]
pub(crate) struct OperationRecord {
    /// The state schema version this record was written at, reported as
    /// `RawOperationKind::schema_version` and compared against what this build reads.
    pub(crate) schema_version: u32,
    /// The SDK's own kind tag, from `crate::operation::kinds`.
    pub(crate) kind: String,
    /// The upstream module kind that owns the operation, verbatim (`"mint"`, `"lnv2"`, …).
    pub(crate) module: String,
    /// Milliseconds since the Unix epoch, taken when the record was written.
    ///
    /// The client's log keeps its own creation time in the chronological index key rather than in
    /// the entry, and reading it costs a scan, so the SDK keeps its own copy.
    pub(crate) created_at: u64,
    /// The kind's details record as JSON, written once when the operation is created and updated
    /// only to fill in a documented fill-in-later field.
    pub(crate) details: String,
    /// How far the operation had got when a mapping last needed to know.
    ///
    /// Only ever increases. Two upstream events carry the same name for opposite outcomes
    /// depending on whether funding completed, and after a restart this is the only way to tell
    /// them apart.
    pub(crate) phase: Option<u32>,
    /// When a cancellation was first asked for, in milliseconds since the epoch.
    ///
    /// Written once and never rewritten: a second request is not a second intent.
    pub(crate) cancel_requested_at: Option<u64>,
    /// The final state as the driver encoded it, once one was observed.
    ///
    /// Lets a history row report a finished operation as finished without decoding it, and is
    /// what makes finality a recorded fact rather than something derived at read time.
    pub(crate) final_state: Option<String>,
}

impl core::fmt::Debug for OperationRecord {
    /// Hand-written so that the two opaque payloads never reach a log: a details record can
    /// carry bearer artifacts (the notes an ecash send handed over) and a final state can too,
    /// and both are stored as JSON that bypasses the redacting `Debug` the typed values have.
    /// This record sits inside every operation handle's `Debug`, so redacting here covers all
    /// of them.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OperationRecord")
            .field("schema_version", &self.schema_version)
            .field("kind", &self.kind)
            .field("module", &self.module)
            .field("created_at", &self.created_at)
            .field("details", &"<redacted>")
            .field("phase", &self.phase)
            .field("cancel_requested_at", &self.cancel_requested_at)
            .field(
                "final_state",
                &self.final_state.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// One entry of the chronological index: the operation ids of a federation, oldest first.
///
/// Ordered by `created_at` before `id`, so a descending scan is newest-first and ties break
/// deterministically.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct OperationIndexKey {
    /// Milliseconds since the Unix epoch, the same value as
    /// [`OperationRecord::created_at`].
    pub(crate) created_at: u64,
    /// The operation this entry points at.
    pub(crate) id: fedimint_core::core::OperationId,
}

/// The whole chronological index of one federation.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct OperationIndexKeyPrefix;

impl_db_record!(
    key = OperationRecordKey,
    value = OperationRecord,
    db_prefix = FederationDbPrefix::OperationRecord,
);
impl_db_lookup!(
    key = OperationRecordKey,
    query_prefix = OperationRecordKeyPrefix
);

impl_db_record!(
    key = OperationIndexKey,
    value = (),
    db_prefix = FederationDbPrefix::OperationIndex,
);
impl_db_lookup!(
    key = OperationIndexKey,
    query_prefix = OperationIndexKeyPrefix
);

/// The key of the one value [`FederationDbPrefix::DepositCursor`] holds: the position in the
/// client's event log that the next search for on-chain deposits starts from.
#[derive(Debug, Clone, Encodable, Decodable)]
pub(crate) struct DepositCursorKey;

impl_db_record!(
    key = DepositCursorKey,
    value = u64,
    db_prefix = FederationDbPrefix::DepositCursor,
);

/// The SDK's clock, in milliseconds since the Unix epoch.
///
/// Saturates rather than panicking on a clock far in the future, because a wrong timestamp is a
/// cosmetic defect in a history row and a panic is not.
//
// `fedimint_core::time` rather than `std::time::SystemTime::now`, which has no implementation on
// wasm: `fedimint-core/src/time.rs:4-14` reads `js_sys::Date` there instead.
pub(crate) fn now_millis() -> u64 {
    u64::try_from(fedimint_core::time::duration_since_epoch().as_millis()).unwrap_or(u64::MAX)
}

/// Milliseconds since the Unix epoch for a time the client recorded.
///
/// A time before the epoch is reported as zero rather than as an error: it can only come from a
/// machine whose clock was wrong when the entry was written, and a history row out of order is a
/// better outcome than a lookup that fails.
pub(crate) fn millis_of(time: std::time::SystemTime) -> u64 {
    time.duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

/// Maps a database failure onto the crate's transient storage code.
///
/// [`ErrorCode::Storage`](crate::ErrorCode::Storage) is documented as a backend fault, which is
/// what every failure reaching here is: a store whose *contents* are wrong is reported as
/// `StorageOrphaned`, `SeedMismatch` or `StorageInUse` by the code that reads them.
pub(crate) fn storage_error(cause: impl core::fmt::Display) -> crate::Error {
    crate::Error::new(
        crate::ErrorCode::Storage,
        format!("could not read or write local storage: {cause}"),
    )
}

/// Opens the native backend at `dir`, the way `SdkBuilder::build` opens a
/// [`Storage::at`](crate::Storage::at) location.
///
/// For the tests that have to close a store and open it again: an in-memory database cannot
/// show that a record survives the process that wrote it, and building a whole `Sdk` to get at
/// one would need a federation to join.
//
// If T5 grows a `pub(crate)` opener of its own, delete this and call that instead: two ways of
// opening the same store is one more than there should be.
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) async fn open_native_root(
    dir: &std::path::Path,
) -> crate::Result<fedimint_core::db::Database> {
    let path = dir.join("db");
    let raw =
        tokio::task::spawn_blocking(move || fedimint_rocksdb::RocksDb::build(path).open_blocking())
            .await
            .map_err(storage_error)?
            .map_err(storage_error)?;
    Ok(fedimint_core::db::Database::new(
        raw,
        fedimint_core::module::registry::ModuleDecoderRegistry::default(),
    ))
}

/// A fresh, empty root database held entirely in memory.
///
/// The same value [`Storage::in_memory`](crate::Storage::in_memory) names, built directly so a
/// unit test does not have to run the whole builder to get one.
#[cfg(test)]
pub(crate) fn in_memory_root() -> fedimint_core::db::Database {
    fedimint_core::db::Database::new(
        fedimint_core::db::mem_impl::MemDatabase::new(),
        fedimint_core::module::registry::ModuleDecoderRegistry::default(),
    )
}

/// One federation's namespace inside a root database, as the builder hands it to the client.
#[cfg(test)]
pub(crate) fn federation_namespace(
    root: &fedimint_core::db::Database,
    id: [u8; 32],
) -> fedimint_core::db::Database {
    let mut prefix = vec![FEDERATION_NAMESPACE_TAG];
    prefix.extend_from_slice(&id);
    root.with_prefix(prefix)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod operation_record_tests;

/// A database whose commits can be made to fail on demand, for tests that need to see what
/// the SDK does when a durable write fails.
#[cfg(test)]
pub(crate) mod failing;
