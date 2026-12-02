//! Operation identity, canonical fingerprinting, receipt state machine, and
//! pluggable idempotency store for Blitz writes (both single-action and
//! composed staged-transaction execution).
//!
//! Safety invariants:
//! - An [`OperationId`] is a bounded opaque ASCII identifier scoped to a
//!   caller session/binding and optional domain.
//! - Replaying the same [`OperationId`] with an identical
//!   [`OperationFingerprint`] returns the stored receipt without re-executing
//!   side effects (`AlreadyCommitted`, `AlreadyAborted`, or `InFlight`).
//! - Replaying the same [`OperationId`] with a different fingerprint is always
//!   refused with `operation_conflict`.
//! - Receipt states are mutually exclusive: `Unknown` (no record), `Pending`,
//!   `Committed { value }`, or `Aborted { error }`. Terminal states never
//!   transition back or change.
//! - `Unknown` never proves failure; callers must inspect receipts or
//!   reconcile state rather than inventing a new operation ID blindly.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_OPERATION_ID_BYTES: usize = 128;
const MAX_DOMAIN_BYTES: usize = 64;

/// A validated, bounded operation identifier supplied by the caller for
/// idempotent execution and receipt lookup.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationId(String);

impl OperationId {
    /// Validate an operation identifier: non-empty, at most 128 bytes of
    /// printable ASCII `[A-Za-z0-9._:-]`.
    pub fn parse(raw: &str) -> Result<Self, WriteError> {
        if raw.is_empty()
            || raw.len() > MAX_OPERATION_ID_BYTES
            || !raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        {
            return Err(WriteError::non_retryable(
                "invalid_argument",
                "operation must be 1..=128 ASCII characters from [A-Za-z0-9._:-]",
            ));
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OperationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validate an optional receipt domain identifier: non-empty, at most 64 bytes
/// of lowercase ASCII `[a-z0-9_.-]` starting with `[a-z]`.
pub fn validate_domain(raw: &str) -> Result<&str, WriteError> {
    let bytes = raw.as_bytes();
    if bytes.is_empty()
        || bytes.len() > MAX_DOMAIN_BYTES
        || !bytes[0].is_ascii_lowercase()
        || !bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
    {
        return Err(WriteError::non_retryable(
            "invalid_argument",
            "domain must be 1..=64 lowercase ASCII characters starting with [a-z]",
        ));
    }
    Ok(raw)
}

/// Compute a canonical `sha256:<hex>` fingerprint binding an operation to its
/// scope key, domain, execution kind, target (action name or program format),
/// and canonical payload bytes.
pub fn operation_fingerprint(
    scope_key: &str,
    domain: Option<&str>,
    kind: &str,
    target: &str,
    canonical_payload: &[u8],
) -> String {
    let mut h = Sha256::new();
    for part in [scope_key, domain.unwrap_or(""), kind, target] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update((canonical_payload.len() as u64).to_be_bytes());
    h.update(canonical_payload);
    let digest = h.finalize();
    let mut hex = String::with_capacity(7 + 64);
    hex.push_str("sha256:");
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Structured error returned by write execution and receipt operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteError {
    pub code: String,
    pub retryable: bool,
    pub retry_after_ms: Option<u64>,
    pub hint: Option<String>,
}

impl WriteError {
    pub fn non_retryable(code: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            retryable: false,
            retry_after_ms: None,
            hint: Some(hint.into()),
        }
    }

    pub fn retryable(code: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            retryable: true,
            retry_after_ms: None,
            hint: Some(hint.into()),
        }
    }

    pub fn with_retry_after(mut self, ms: u64) -> Self {
        self.retry_after_ms = Some(ms);
        self
    }

    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "code": self.code,
            "retryable": self.retryable,
        });
        if let Some(ms) = self.retry_after_ms {
            obj["retry_after_ms"] = json!(ms);
        }
        if let Some(hint) = &self.hint {
            obj["hint"] = json!(hint);
        }
        obj
    }
}

/// Mutually exclusive lifecycle state of a durable operation receipt.
#[derive(Debug, Clone, PartialEq)]
pub enum ReceiptStatus {
    /// Committed durably with its recorded result value.
    Committed { value: Value },
    /// Currently executing or awaiting asynchronous settlement.
    Pending,
    /// Terminated without durable side effects.
    Aborted { error: WriteError },
    /// Not found / not yet observable; never proves failure.
    Unknown,
}

impl ReceiptStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Committed { .. } => "committed",
            Self::Pending => "pending",
            Self::Aborted { .. } => "aborted",
            Self::Unknown => "unknown",
        }
    }
}

/// Durable receipt record for one scoped operation.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptRecord {
    pub operation: String,
    pub domain: Option<String>,
    pub fingerprint: Option<String>,
    pub status: ReceiptStatus,
    pub recorded_at_ms: u64,
}

impl ReceiptRecord {
    pub fn unknown(operation: &OperationId, domain: Option<&str>) -> Self {
        Self {
            operation: operation.as_str().to_owned(),
            domain: domain.map(str::to_owned),
            fingerprint: None,
            status: ReceiptStatus::Unknown,
            recorded_at_ms: now_ms(),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "operation": self.operation,
            "status": self.status.as_str(),
            "recorded_at_ms": self.recorded_at_ms,
        });
        if let Some(domain) = &self.domain {
            obj["domain"] = json!(domain);
        }
        if let Some(fp) = &self.fingerprint {
            obj["fingerprint"] = json!(fp);
        }
        match &self.status {
            ReceiptStatus::Committed { value } => {
                obj["value"] = value.clone();
            }
            ReceiptStatus::Aborted { error } => {
                obj["error"] = error.to_json();
            }
            ReceiptStatus::Pending | ReceiptStatus::Unknown => {}
        }
        obj
    }
}

/// Result of attempting to claim an operation ID before executing side effects.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaimResult {
    /// Fresh claim recorded as `Pending`; caller owns execution.
    Claimed(ReceiptRecord),
    /// Identical operation already committed; return stored result without re-executing.
    AlreadyCommitted(ReceiptRecord),
    /// Identical operation already aborted; return stored refusal without re-executing.
    AlreadyAborted(ReceiptRecord),
    /// Identical operation is currently executing; do not double-execute.
    InFlight(ReceiptRecord),
    /// Operation ID was previously used with a different payload/fingerprint.
    Conflict,
}

/// Public outcome of an `execute` call.
#[derive(Debug, Clone, PartialEq)]
pub enum ExecuteOutcome {
    /// Action or transaction completed with durable effect.
    Done {
        value: Value,
        receipt: Option<ReceiptRecord>,
    },
    /// Rejected before effect or rolled back cleanly: provably zero side effect.
    Rejected {
        error: WriteError,
        receipt: Option<ReceiptRecord>,
    },
    /// Accepted and still executing / awaiting asynchronous completion.
    Pending { receipt: ReceiptRecord },
    /// Effect is uncertain after dispatch; caller must inspect receipt or re-read state.
    Unknown {
        operation: Option<String>,
        domain: Option<String>,
        error: WriteError,
    },
}

impl ExecuteOutcome {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Done { value, receipt } => {
                let mut obj = json!({
                    "outcome": "done",
                    "value": value,
                });
                if let Some(r) = receipt {
                    obj["receipt"] = r.to_json();
                }
                obj
            }
            Self::Rejected { error, receipt } => {
                let mut obj = json!({
                    "outcome": "rejected",
                    "error": error.to_json(),
                });
                if let Some(r) = receipt {
                    obj["receipt"] = r.to_json();
                }
                obj
            }
            Self::Pending { receipt } => json!({
                "outcome": "pending",
                "receipt": receipt.to_json(),
            }),
            Self::Unknown {
                operation,
                domain,
                error,
            } => {
                let mut obj = json!({
                    "outcome": "unknown",
                    "error": error.to_json(),
                });
                if let Some(op) = operation {
                    obj["operation"] = json!(op);
                }
                if let Some(d) = domain {
                    obj["domain"] = json!(d);
                }
                obj
            }
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Self::Rejected { .. } | Self::Unknown { .. })
    }
}

/// Pluggable receipt & idempotency store.
///
/// Durable backends (SQLite, PostgreSQL, append-only journals, [`FileReceiptStore`])
/// implement this trait and return `is_durable() == true` to enforce crash-safe
/// atomic claim -> terminal transitions across process restarts.
pub trait ReceiptStore: Send + Sync {
    /// Whether claimed operations and terminal receipts survive process restarts.
    /// Defaults to `false` (ephemeral); restart-safe idempotent writes require a
    /// durable store unless explicitly opted into ephemeral testing/demo mode.
    fn is_durable(&self) -> bool {
        false
    }

    fn claim_pending(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        fingerprint: &str,
    ) -> Result<ClaimResult, WriteError>;

    fn commit(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        value: Value,
    ) -> Result<ReceiptRecord, WriteError>;

    fn abort(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        error: WriteError,
    ) -> Result<ReceiptRecord, WriteError>;

    fn get(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
    ) -> Result<Option<ReceiptRecord>, WriteError>;
}

type StoreKey = (String, String, String);

/// Thread-safe in-memory [`ReceiptStore`] reference implementation for tests,
/// demos, and single-process ephemeral servers.
#[derive(Debug, Default)]
pub struct MemoryReceiptStore {
    records: Mutex<BTreeMap<StoreKey, ReceiptRecord>>,
}

impl MemoryReceiptStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn key(scope_key: &str, domain: Option<&str>, operation: &OperationId) -> StoreKey {
        (
            scope_key.to_owned(),
            domain.unwrap_or("").to_owned(),
            operation.as_str().to_owned(),
        )
    }
}

impl ReceiptStore for MemoryReceiptStore {
    fn claim_pending(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        fingerprint: &str,
    ) -> Result<ClaimResult, WriteError> {
        let mut guard = self
            .records
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        let key = Self::key(scope_key, domain, operation);
        if let Some(existing) = guard.get(&key) {
            if existing.fingerprint.as_deref() != Some(fingerprint) {
                return Ok(ClaimResult::Conflict);
            }
            return Ok(match &existing.status {
                ReceiptStatus::Committed { .. } => ClaimResult::AlreadyCommitted(existing.clone()),
                ReceiptStatus::Aborted { .. } => ClaimResult::AlreadyAborted(existing.clone()),
                ReceiptStatus::Pending => ClaimResult::InFlight(existing.clone()),
                ReceiptStatus::Unknown => ClaimResult::Conflict,
            });
        }
        let rec = ReceiptRecord {
            operation: operation.as_str().to_owned(),
            domain: domain.map(str::to_owned),
            fingerprint: Some(fingerprint.to_owned()),
            status: ReceiptStatus::Pending,
            recorded_at_ms: now_ms(),
        };
        guard.insert(key, rec.clone());
        Ok(ClaimResult::Claimed(rec))
    }

    fn commit(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        value: Value,
    ) -> Result<ReceiptRecord, WriteError> {
        let mut guard = self
            .records
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        let key = Self::key(scope_key, domain, operation);
        let Some(rec) = guard.get_mut(&key) else {
            return Err(WriteError::non_retryable(
                "not_found",
                "cannot commit an unclaimed operation",
            ));
        };
        if !matches!(rec.status, ReceiptStatus::Pending) {
            return Err(WriteError::non_retryable(
                "operation_conflict",
                "operation already reached a terminal receipt state",
            ));
        }
        rec.status = ReceiptStatus::Committed { value };
        rec.recorded_at_ms = now_ms();
        Ok(rec.clone())
    }

    fn abort(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        error: WriteError,
    ) -> Result<ReceiptRecord, WriteError> {
        let mut guard = self
            .records
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        let key = Self::key(scope_key, domain, operation);
        let Some(rec) = guard.get_mut(&key) else {
            return Err(WriteError::non_retryable(
                "not_found",
                "cannot abort an unclaimed operation",
            ));
        };
        if !matches!(rec.status, ReceiptStatus::Pending) {
            return Err(WriteError::non_retryable(
                "operation_conflict",
                "operation already reached a terminal receipt state",
            ));
        }
        rec.status = ReceiptStatus::Aborted { error };
        rec.recorded_at_ms = now_ms();
        Ok(rec.clone())
    }

    fn get(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
    ) -> Result<Option<ReceiptRecord>, WriteError> {
        let guard = self
            .records
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        Ok(guard.get(&Self::key(scope_key, domain, operation)).cloned())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug)]
struct FileStoreState {
    records: BTreeMap<StoreKey, ReceiptRecord>,
    dir_sync_pending: bool,
}

/// Crash-safe file-backed [`ReceiptStore`] using an exclusive lifetime lock
/// file, owner-only permissions (`0600` files / `0700` directory), unique temp
/// files, and atomic write + fsync + rename + parent-directory fsync so claimed
/// operations and receipts survive crashes and cannot be double-opened.
#[derive(Debug)]
pub struct FileReceiptStore {
    path: PathBuf,
    parent_dir: PathBuf,
    _lock_file: std::fs::File,
    tmp_seq: AtomicU64,
    state: Mutex<FileStoreState>,
}

fn validate_store_path_name(path: &Path) -> Result<(), WriteError> {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Err(WriteError::non_retryable(
            "backend_error",
            "receipt store path must name a regular file",
        ));
    };
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with(".lock")
        || name.contains(".tmp.")
    {
        return Err(WriteError::non_retryable(
            "backend_error",
            "receipt store path cannot use reserved sidecar suffixes (.lock, .tmp.*)",
        ));
    }
    Ok(())
}

fn ensure_private_parent_dir(path: &Path) -> Result<PathBuf, WriteError> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let mut created_ancestors = Vec::new();
    if !parent.exists() {
        let mut missing = Vec::new();
        let mut cur = parent.as_path();
        while !cur.exists() {
            missing.push(cur.to_path_buf());
            match cur.parent() {
                Some(p) if !p.as_os_str().is_empty() => cur = p,
                _ => break,
            }
        }
        missing.reverse();
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        for dir in missing {
            match builder.create(&dir) {
                Ok(()) => created_ancestors.push(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => {
                    return Err(WriteError::non_retryable(
                        "backend_error",
                        "failed to create private receipt directory",
                    ));
                }
            }
        }
        if let Some(first) = created_ancestors.first() {
            let above = match first.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            sync_dir(above).map_err(|_| {
                WriteError::non_retryable(
                    "backend_error",
                    "failed to sync parent directory of receipt store",
                )
            })?;
        }
        for dir in &created_ancestors {
            sync_dir(dir).map_err(|_| {
                WriteError::non_retryable("backend_error", "failed to sync receipt directory")
            })?;
        }
    }
    let lmeta = std::fs::symlink_metadata(&parent).map_err(|_| {
        WriteError::non_retryable("backend_error", "failed to stat receipt directory")
    })?;
    if lmeta.file_type().is_symlink() || !lmeta.is_dir() {
        return Err(WriteError::non_retryable(
            "backend_error",
            "receipt store parent must be a real directory (not a symlink)",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (lmeta.mode() & 0o077) != 0 {
            return Err(WriteError::non_retryable(
                "backend_error",
                "receipt store directory must be private (mode 0700, no group/other access)",
            ));
        }
    }
    std::fs::canonicalize(&parent).map_err(|_| {
        WriteError::non_retryable("backend_error", "failed to canonicalize receipt directory")
    })
}

fn open_owner_only_create_new(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    let f = std::fs::File::open(dir)?;
    f.sync_all()
}

impl FileReceiptStore {
    /// Open or create a durable receipt store at `path`, acquiring an exclusive
    /// non-blocking lifetime lock so two instances cannot open the same path
    /// concurrently, and loading any persisted records from disk.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, WriteError> {
        let raw_path = path.as_ref();
        validate_store_path_name(raw_path)?;
        let parent_dir = ensure_private_parent_dir(raw_path)?;
        let file_name = raw_path
            .file_name()
            .ok_or_else(|| WriteError::non_retryable("backend_error", "missing file name"))?;
        let path = parent_dir.join(file_name);
        let lock_path = {
            let mut os = path.as_os_str().to_os_string();
            os.push(".lock");
            PathBuf::from(os)
        };
        if let Ok(lm) = std::fs::symlink_metadata(&lock_path)
            && (lm.file_type().is_symlink() || !lm.is_file())
        {
            return Err(WriteError::non_retryable(
                "backend_error",
                "receipt store lock path must be a regular file",
            ));
        }
        let mut lock_opts = std::fs::OpenOptions::new();
        lock_opts
            .read(true)
            .write(true)
            .create(true)
            .truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            lock_opts.mode(0o600);
        }
        let lock_file = lock_opts.open(&lock_path).map_err(|_| {
            WriteError::non_retryable("backend_error", "failed to open receipt store lock")
        })?;
        lock_file.try_lock().map_err(|_| {
            WriteError::non_retryable(
                "backend_error",
                "receipt store is already locked by another instance",
            )
        })?;
        sync_dir(&parent_dir).map_err(|_| {
            WriteError::non_retryable("backend_error", "failed to sync receipt directory")
        })?;

        let mut map = BTreeMap::new();
        if let Ok(lmeta) = std::fs::symlink_metadata(&path) {
            if lmeta.file_type().is_symlink() || !lmeta.is_file() {
                return Err(WriteError::non_retryable(
                    "backend_error",
                    "receipt store path must be a regular file (not a symlink)",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if (lmeta.mode() & 0o077) != 0 {
                    return Err(WriteError::non_retryable(
                        "backend_error",
                        "receipt store file must be owner-only (mode 0600)",
                    ));
                }
            }
            let bytes = std::fs::read(&path).map_err(|_| {
                WriteError::non_retryable("backend_error", "failed to read receipt store")
            })?;
            if !bytes.is_empty() {
                let raw: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    WriteError::non_retryable("backend_error", "corrupt receipt store JSON")
                })?;
                let entries = raw.as_array().ok_or_else(|| {
                    WriteError::non_retryable("backend_error", "corrupt receipt store entries")
                })?;
                for entry in entries {
                    let scope_key = entry["scope_key"].as_str().unwrap_or_default().to_owned();
                    let domain = entry["domain"].as_str().map(str::to_owned);
                    let operation = entry["operation"].as_str().unwrap_or_default().to_owned();
                    let fingerprint = entry["fingerprint"].as_str().map(str::to_owned);
                    let recorded_at_ms = entry["recorded_at_ms"].as_u64().unwrap_or(0);
                    let status = match entry["status"].as_str() {
                        Some("pending") => ReceiptStatus::Pending,
                        Some("committed") => ReceiptStatus::Committed {
                            value: entry["value"].clone(),
                        },
                        Some("aborted") => {
                            let err_obj = &entry["error"];
                            ReceiptStatus::Aborted {
                                error: WriteError {
                                    code: err_obj["code"]
                                        .as_str()
                                        .unwrap_or("backend_error")
                                        .to_owned(),
                                    retryable: err_obj["retryable"].as_bool().unwrap_or(false),
                                    retry_after_ms: err_obj["retry_after_ms"].as_u64(),
                                    hint: err_obj["hint"].as_str().map(str::to_owned),
                                },
                            }
                        }
                        _ => ReceiptStatus::Unknown,
                    };
                    let key = (
                        scope_key,
                        domain.clone().unwrap_or_default(),
                        operation.clone(),
                    );
                    map.insert(
                        key,
                        ReceiptRecord {
                            operation,
                            domain,
                            fingerprint,
                            status,
                            recorded_at_ms,
                        },
                    );
                }
            }
        }
        Ok(Self {
            path,
            parent_dir,
            _lock_file: lock_file,
            tmp_seq: AtomicU64::new(0),
            state: Mutex::new(FileStoreState {
                records: map,
                dir_sync_pending: false,
            }),
        })
    }

    fn ensure_synced(&self, state: &mut FileStoreState) -> Result<(), WriteError> {
        if state.dir_sync_pending {
            sync_dir(&self.parent_dir).map_err(|_| {
                WriteError::non_retryable(
                    "outcome_unknown",
                    "receipt directory sync still pending; cannot acknowledge durability",
                )
            })?;
            state.dir_sync_pending = false;
        }
        Ok(())
    }

    fn persist(&self, state: &mut FileStoreState) -> Result<(), WriteError> {
        let mut entries = Vec::with_capacity(state.records.len());
        for ((scope_key, _, _), rec) in &state.records {
            let mut obj = rec.to_json();
            if let Some(m) = obj.as_object_mut() {
                m.insert("scope_key".into(), json!(scope_key));
            }
            entries.push(obj);
        }
        let bytes = serde_json::to_vec(&entries).map_err(|_| {
            WriteError::non_retryable("backend_error", "failed to serialize receipt store")
        })?;
        let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
        let tmp = {
            let mut os = self.path.as_os_str().to_os_string();
            os.push(format!(".tmp.{}.{seq}", std::process::id()));
            PathBuf::from(os)
        };
        let mut file = open_owner_only_create_new(&tmp).map_err(|_| {
            WriteError::non_retryable("backend_error", "failed to create temp receipt file")
        })?;
        if file.write_all(&bytes).is_err() || file.sync_all().is_err() {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(WriteError::non_retryable(
                "backend_error",
                "failed to write and fsync temp receipt file",
            ));
        }
        drop(file);
        std::fs::rename(&tmp, &self.path).map_err(|_| {
            let _ = std::fs::remove_file(&tmp);
            WriteError::non_retryable("backend_error", "failed to rename receipt file")
        })?;
        if sync_dir(&self.parent_dir).is_err() {
            state.dir_sync_pending = true;
            return Err(WriteError::non_retryable(
                "outcome_unknown",
                "receipt directory sync failed after rename; treat outcome as uncertain",
            ));
        }
        state.dir_sync_pending = false;
        Ok(())
    }
}

impl ReceiptStore for FileReceiptStore {
    fn is_durable(&self) -> bool {
        true
    }

    fn claim_pending(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        fingerprint: &str,
    ) -> Result<ClaimResult, WriteError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        self.ensure_synced(&mut guard)?;
        let key = MemoryReceiptStore::key(scope_key, domain, operation);
        if let Some(existing) = guard.records.get(&key) {
            if existing.fingerprint.as_deref() != Some(fingerprint) {
                return Ok(ClaimResult::Conflict);
            }
            return Ok(match &existing.status {
                ReceiptStatus::Committed { .. } => ClaimResult::AlreadyCommitted(existing.clone()),
                ReceiptStatus::Aborted { .. } => ClaimResult::AlreadyAborted(existing.clone()),
                ReceiptStatus::Pending => ClaimResult::InFlight(existing.clone()),
                ReceiptStatus::Unknown => ClaimResult::Conflict,
            });
        }
        let rec = ReceiptRecord {
            operation: operation.as_str().to_owned(),
            domain: domain.map(str::to_owned),
            fingerprint: Some(fingerprint.to_owned()),
            status: ReceiptStatus::Pending,
            recorded_at_ms: now_ms(),
        };
        guard.records.insert(key.clone(), rec.clone());
        if let Err(err) = self.persist(&mut guard) {
            if err.code != "outcome_unknown" {
                guard.records.remove(&key);
            }
            return Err(err);
        }
        Ok(ClaimResult::Claimed(rec))
    }

    fn commit(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        value: Value,
    ) -> Result<ReceiptRecord, WriteError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        let key = MemoryReceiptStore::key(scope_key, domain, operation);
        let prev = guard.records.get(&key).cloned().ok_or_else(|| {
            WriteError::non_retryable("operation_conflict", "cannot commit unclaimed operation")
        })?;
        match &prev.status {
            ReceiptStatus::Pending => {
                let mut next = prev.clone();
                next.status = ReceiptStatus::Committed { value };
                next.recorded_at_ms = now_ms();
                guard.records.insert(key.clone(), next.clone());
                if let Err(err) = self.persist(&mut guard) {
                    if err.code != "outcome_unknown" {
                        guard.records.insert(key, prev);
                    }
                    return Err(err);
                }
                Ok(next)
            }
            ReceiptStatus::Committed { .. } => {
                self.ensure_synced(&mut guard)?;
                Ok(prev)
            }
            ReceiptStatus::Aborted { .. } | ReceiptStatus::Unknown => Err(
                WriteError::non_retryable("operation_conflict", "operation already aborted"),
            ),
        }
    }

    fn abort(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        error: WriteError,
    ) -> Result<ReceiptRecord, WriteError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        let key = MemoryReceiptStore::key(scope_key, domain, operation);
        let prev = guard.records.get(&key).cloned().ok_or_else(|| {
            WriteError::non_retryable("operation_conflict", "cannot abort unclaimed operation")
        })?;
        match &prev.status {
            ReceiptStatus::Pending => {
                let mut next = prev.clone();
                next.status = ReceiptStatus::Aborted { error };
                next.recorded_at_ms = now_ms();
                guard.records.insert(key.clone(), next.clone());
                if let Err(err) = self.persist(&mut guard) {
                    if err.code != "outcome_unknown" {
                        guard.records.insert(key, prev);
                    }
                    return Err(err);
                }
                Ok(next)
            }
            ReceiptStatus::Aborted { .. } => {
                self.ensure_synced(&mut guard)?;
                Ok(prev)
            }
            ReceiptStatus::Committed { .. } | ReceiptStatus::Unknown => Err(
                WriteError::non_retryable("operation_conflict", "operation already committed"),
            ),
        }
    }

    fn get(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
    ) -> Result<Option<ReceiptRecord>, WriteError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| WriteError::retryable("backend_error", "receipt store lock poisoned"))?;
        self.ensure_synced(&mut guard)?;
        Ok(guard
            .records
            .get(&MemoryReceiptStore::key(scope_key, domain, operation))
            .cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_id_validation_bounds_charset_and_length() {
        assert!(OperationId::parse("op-123:abc_4.5").is_ok());
        assert!(OperationId::parse("").is_err());
        assert!(OperationId::parse("has space").is_err());
        assert!(OperationId::parse("../escape").is_err());
        assert!(OperationId::parse(&"a".repeat(128)).is_ok());
        assert!(OperationId::parse(&"a".repeat(129)).is_err());
    }

    #[test]
    fn domain_validation_bounds_charset() {
        assert!(validate_domain("calls").is_ok());
        assert!(validate_domain("memory_v1.alpha-2").is_ok());
        assert!(validate_domain("").is_err());
        assert!(validate_domain("Calls").is_err());
        assert!(validate_domain("1abc").is_err());
        assert!(validate_domain(&"a".repeat(65)).is_err());
    }

    #[test]
    fn memory_receipt_store_enforces_state_machine_and_isolation() {
        let store = MemoryReceiptStore::new();
        let op = OperationId::parse("op-1").unwrap();
        let fp1 = operation_fingerprint("sess:1", Some("calls"), "action", "calls.start", b"{}");
        let fp2 = operation_fingerprint(
            "sess:1",
            Some("calls"),
            "action",
            "calls.start",
            b"{\"x\":1}",
        );
        assert_ne!(fp1, fp2);

        // First claim succeeds.
        let claimed = store
            .claim_pending("sess:1", Some("calls"), &op, &fp1)
            .unwrap();
        assert!(matches!(claimed, ClaimResult::Claimed(_)));

        // Concurrent identical claim reports InFlight.
        let inflight = store
            .claim_pending("sess:1", Some("calls"), &op, &fp1)
            .unwrap();
        assert!(matches!(inflight, ClaimResult::InFlight(_)));

        // Different payload with same op reports Conflict.
        let conflict = store
            .claim_pending("sess:1", Some("calls"), &op, &fp2)
            .unwrap();
        assert_eq!(conflict, ClaimResult::Conflict);

        // Commit transitions Pending -> Committed.
        let committed = store
            .commit("sess:1", Some("calls"), &op, json!({"id": "call-1"}))
            .unwrap();
        assert_eq!(committed.status.as_str(), "committed");

        // Re-commit or abort after commit fails.
        assert!(
            store
                .commit("sess:1", Some("calls"), &op, json!({}))
                .is_err()
        );
        assert!(
            store
                .abort(
                    "sess:1",
                    Some("calls"),
                    &op,
                    WriteError::non_retryable("failed", "x")
                )
                .is_err()
        );

        // Identical replay returns AlreadyCommitted; changed payload returns Conflict.
        let replay = store
            .claim_pending("sess:1", Some("calls"), &op, &fp1)
            .unwrap();
        assert!(matches!(replay, ClaimResult::AlreadyCommitted(_)));
        assert_eq!(
            store
                .claim_pending("sess:1", Some("calls"), &op, &fp2)
                .unwrap(),
            ClaimResult::Conflict
        );

        // Different scope or domain is isolated.
        assert!(store.get("sess:2", Some("calls"), &op).unwrap().is_none());
        assert!(store.get("sess:1", Some("review"), &op).unwrap().is_none());

        // Abort lifecycle on a separate op.
        let op2 = OperationId::parse("op-2").unwrap();
        assert!(matches!(
            store
                .claim_pending("sess:1", Some("calls"), &op2, &fp1)
                .unwrap(),
            ClaimResult::Claimed(_)
        ));
        let aborted = store
            .abort(
                "sess:1",
                Some("calls"),
                &op2,
                WriteError::non_retryable("permission_denied", "denied"),
            )
            .unwrap();
        assert_eq!(aborted.status.as_str(), "aborted");
        assert!(matches!(
            store
                .claim_pending("sess:1", Some("calls"), &op2, &fp1)
                .unwrap(),
            ClaimResult::AlreadyAborted(_)
        ));
    }
}
