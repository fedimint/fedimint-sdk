//! Shared wallet setup and federation attachment for the runnable examples.

use std::io::{IsTerminal as _, Write as _};

use fedimint_sdk::{
    Error, ErrorCode, Federation, InviteCode, Mnemonic, RecoveryState, Result, Sdk, Storage,
};

/// The open SDK and this invocation's explicit Restore choice.
pub struct Wallet {
    sdk: Sdk,
    restore: bool,
    data_dir: String,
}

impl Wallet {
    fn should_restore(&self) -> Result<bool> {
        Ok(self.restore || pending_initial_restore(&self.sdk, &self.data_dir)?)
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorCode::InvalidInput, message)
}

fn read_line(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    std::io::stderr()
        .flush()
        .map_err(|_| invalid("could not display wallet setup"))?;
    let mut line = String::new();
    if std::io::stdin()
        .read_line(&mut line)
        .map_err(|_| invalid("could not read wallet setup"))?
        == 0
    {
        return Err(invalid("wallet setup was cancelled"));
    }
    Ok(line.trim().to_owned())
}

// This marker records initial seed import only, including a crash before the first invite.
// An explicit Restore on an existing wallet is scoped to that invocation; accepted
// recoveries resume from the SDK's per-federation records without changing wallet origin.
fn restore_marker(data_dir: &str) -> std::path::PathBuf {
    std::path::Path::new(data_dir).join("example-restore-intent")
}

fn remember_restore(data_dir: &str) -> Result<()> {
    let file = std::fs::File::create(restore_marker(data_dir))
        .map_err(|_| invalid("could not record Restore intent"))?;
    file.sync_all()
        .map_err(|_| invalid("could not persist Restore intent"))?;
    std::fs::File::open(data_dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| invalid("could not persist Restore directory"))
}

fn clear_restore(data_dir: &str) -> Result<()> {
    match std::fs::remove_file(restore_marker(data_dir)) {
        Ok(()) => std::fs::File::open(data_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| invalid("could not persist cleared Restore intent")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(invalid("could not clear Restore intent")),
    }
}

// Until the first attachment, the marker is the only durable Restore intent.
// The examples never Join while it is pending. recover writes the federation row
// and its recovery record atomically, before the client starts. A stored row
// therefore means the initial intent has been handed off, even if a crash (or
// a quarantined client) prevented clearing the marker before shutdown.
fn pending_initial_restore(sdk: &Sdk, data_dir: &str) -> Result<bool> {
    let pending = restore_marker(data_dir)
        .try_exists()
        .map_err(|_| invalid("could not read Restore intent"))?;
    if pending && !sdk.stored_federations().is_empty() {
        clear_restore(data_dir)?;
        return Ok(false);
    }
    Ok(pending)
}

/// No echoed fallback: unsupported terminals must fail before accepting words.
fn read_secret() -> Result<String> {
    use std::process::{Command, Stdio};
    if !std::io::stdin().is_terminal() {
        return Err(invalid("Restore requires a terminal with no-echo input"));
    }
    let saved = Command::new("stty")
        .arg("-g")
        .stdin(Stdio::inherit())
        .output()
        .map_err(|_| invalid("no-echo input is unavailable"))?;
    if !saved.status.success() {
        return Err(invalid("could not read terminal settings"));
    }
    let saved =
        String::from_utf8(saved.stdout).map_err(|_| invalid("invalid terminal settings"))?;
    struct EchoGuard(String);
    impl Drop for EchoGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("stty")
                .arg(&self.0)
                .stdin(std::process::Stdio::inherit())
                .status();
        }
    }
    let guard = EchoGuard(saved.trim().to_owned());
    let disabled = Command::new("stty")
        .arg("-echo")
        .stdin(Stdio::inherit())
        .status()
        .map_err(|_| invalid("could not disable terminal echo"))?;
    if !disabled.success() {
        return Err(invalid("could not disable terminal echo"));
    }
    let words = read_line("Restore words (input hidden): ");
    drop(guard);
    eprintln!();
    words
}

/// Opens existing storage without creating a seed. On fresh storage, ask for Create or
/// Restore. Automation can select `FM_SDK_EXAMPLE_SETUP=create`; first Restore requires a hidden terminal prompt.
pub async fn build(data_dir: &str) -> Result<Wallet> {
    build_with_setup(data_dir, std::env::var("FM_SDK_EXAMPLE_SETUP"), || {
        read_secret()?.parse()
    })
    .await
}

pub(crate) async fn build_with_setup(
    data_dir: &str,
    setup: std::result::Result<String, std::env::VarError>,
    read_restore: impl FnOnce() -> Result<Mnemonic>,
) -> Result<Wallet> {
    let sdk = Sdk::builder()
        .storage(Storage::at(data_dir)?)
        .build()
        .await?;
    let choice = match setup {
        Ok(choice) => Some(choice),
        Err(std::env::VarError::NotPresent) if sdk.has_mnemonic() => None,
        Err(std::env::VarError::NotPresent) if std::io::stdin().is_terminal() => Some(read_line(
            "No wallet seed. Create or Restore? [create/restore]: ",
        )?),
        Err(_) => {
            return Err(invalid(
                "choose Create or Restore interactively, or set FM_SDK_EXAMPLE_SETUP explicitly",
            ));
        }
    };
    let remembered = pending_initial_restore(&sdk, data_dir)?;
    let mut restore = false;
    match choice.as_deref() {
        Some("create") if !sdk.has_mnemonic() => {
            if remembered {
                clear_restore(data_dir)?;
            }
            sdk.set_mnemonic(&Mnemonic::generate()?).await?;
            // Real applications show the words privately and require backup confirmation.
            eprintln!(
                "new wallet in {data_dir}: back up Sdk::export_mnemonic before using real funds"
            );
        }
        Some("restore") if sdk.has_mnemonic() && remembered => {}
        Some("restore") => {
            let words = read_restore()?;
            let seeded = sdk.has_mnemonic();
            if !seeded {
                // New words need durable intent before seed persistence, including a crash.
                remember_restore(data_dir)?;
            }
            // For an existing seed this invocation alone chooses Restore. Its federation's
            // SDK record carries any accepted recovery across restart, never this marker.
            sdk.set_mnemonic(&words).await?;
            restore = seeded;
        }
        None | Some("create") => {}
        Some(_) => return Err(invalid("wallet setup must be create or restore")),
    }
    Ok(Wallet {
        sdk,
        restore,
        data_dir: data_dir.to_owned(),
    })
}

impl Wallet {
    pub async fn shutdown(&self) -> Result<()> {
        self.sdk.shutdown().await
    }

    #[allow(dead_code)] // Only the walkthrough previews before attaching.
    pub async fn preview(&self, invite: &InviteCode) -> Result<fedimint_sdk::FederationPreview> {
        self.sdk.preview(invite).await
    }

    #[cfg(test)]
    #[allow(dead_code)] // Used by the live integration tests.
    pub async fn recovery_status(
        &self,
        id: &fedimint_sdk::FederationId,
    ) -> Result<Option<RecoveryState>> {
        self.sdk.recovery_status(id).await
    }

    /// Joins a new wallet, or recovers one whose user explicitly selected Restore.
    pub async fn open(&self, invite: &str) -> Result<Federation> {
        let invite: InviteCode = invite.parse()?;
        let id = invite.federation_id();
        let restore = self.should_restore()?;
        let wallet = &self.sdk;
        let existing = if wallet
            .stored_federations()
            .iter()
            .any(|stored| stored.id == id)
        {
            Some(wallet.reopen_federation(&id).await?)
        } else {
            None
        };
        if let Some(federation) = existing {
            let recovery_status = wallet.recovery_status(&id).await?;
            require_recovery_record(restore, recovery_status.is_some())?;
            if recovery_status.is_some() {
                let recovery = wallet.resume_recovery(&invite.federation_id()).await?;
                if !matches!(recovery.progress.await_final().await?, RecoveryState::Done) {
                    return Err(invalid(
                        "recovery did not complete; do not use this wallet yet",
                    ));
                }
            }
            return Ok(federation);
        }
        if restore {
            let recovery = wallet.recover(&invite).await?;
            // The SDK records this federation's recovery before returning its handle.
            // Resume from that record after restart, not from wallet-wide intent.
            clear_restore(&self.data_dir)?;
            if !matches!(recovery.progress.await_final().await?, RecoveryState::Done) {
                return Err(invalid(
                    "recovery did not complete; do not use this wallet yet",
                ));
            }
            Ok(recovery.federation)
        } else {
            wallet.join(&invite).await
        }
    }
}

// A normal Join has no recovery record. Matching words alone do not recover its history.
fn require_recovery_record(restore: bool, recorded: bool) -> Result<()> {
    if restore && !recorded {
        return Err(invalid(
            "this federation was joined without recovery; in-place Restore is not supported (keep the existing wallet data)",
        ));
    }
    Ok(())
}

/// Prints a usage line and exits with status 2.
pub fn usage(text: &str) -> ! {
    eprintln!("{text}");
    std::process::exit(2);
}

#[cfg(test)]
mod tests;
