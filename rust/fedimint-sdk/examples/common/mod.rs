//! Shared wallet setup and federation attachment for the runnable examples.

use std::io::{IsTerminal as _, Write as _};

use fedimint_sdk::{
    Error, ErrorCode, Federation, InviteCode, Mnemonic, RecoveryState, Result, Sdk, Storage,
};

/// The open SDK and the durable Restore choice, including earlier invocations.
pub struct Wallet {
    sdk: Sdk,
    restore: bool,
}

impl std::ops::Deref for Wallet {
    type Target = Sdk;

    fn deref(&self) -> &Sdk {
        &self.sdk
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

// Restore intent is deliberately retained: every newly attached federation for restored
// words must be recovered, including after a crash before an invite was accepted.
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
    build_with_setup(data_dir, std::env::var("FM_SDK_EXAMPLE_SETUP")).await
}

async fn build_with_setup(
    data_dir: &str,
    setup: std::result::Result<String, std::env::VarError>,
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
    let remembered = restore_marker(data_dir)
        .try_exists()
        .map_err(|_| invalid("could not read Restore intent"))?;
    let mut restore = remembered;
    match choice.as_deref() {
        Some("create") if !sdk.has_mnemonic() => {
            if remembered {
                std::fs::remove_file(restore_marker(data_dir))
                    .map_err(|_| invalid("could not clear abandoned Restore intent"))?;
                std::fs::File::open(data_dir)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|_| invalid("could not persist Create choice"))?;
            }
            restore = false;
            sdk.set_mnemonic(&Mnemonic::generate()?).await?;
            // Real applications show the words privately and require backup confirmation.
            eprintln!(
                "new wallet in {data_dir}: back up Sdk::export_mnemonic before using real funds"
            );
        }
        Some("restore") if sdk.has_mnemonic() && remembered => {}
        Some("restore") => {
            let words = read_secret()?.parse::<Mnemonic>()?;
            if sdk.has_mnemonic() {
                sdk.set_mnemonic(&words).await?;
            }
            remember_restore(data_dir)?;
            restore = true;
            // Always validate explicit Restore, including when this location has a seed.
            sdk.set_mnemonic(&words).await?;
        }
        None | Some("create") => {}
        Some(_) => return Err(invalid("wallet setup must be create or restore")),
    }
    Ok(Wallet { sdk, restore })
}

/// Joins a new wallet, or recovers one whose user explicitly selected Restore.
pub async fn open(wallet: &Wallet, invite: &str) -> Result<Federation> {
    let invite: InviteCode = invite.parse()?;
    let id = invite.federation_id();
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
        if wallet
            .recovery_status(&invite.federation_id())
            .await?
            .is_some()
        {
            let recovery = wallet.resume_recovery(&invite.federation_id()).await?;
            if !matches!(recovery.progress.await_final().await?, RecoveryState::Done) {
                return Err(invalid(
                    "recovery did not complete; do not use this wallet yet",
                ));
            }
        }
        return Ok(federation);
    }
    if wallet.restore {
        let recovery = wallet.recover(&invite).await?;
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

/// Prints a usage line and exits with status 2.
pub fn usage(text: &str) -> ! {
    eprintln!("{text}");
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn restore_intent_survives_saving_words_before_an_invite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let sdk = Sdk::builder()
            .storage(Storage::at(path).unwrap())
            .build()
            .await
            .unwrap();
        remember_restore(path).unwrap();
        sdk.set_mnemonic(&Mnemonic::generate().unwrap())
            .await
            .unwrap();
        sdk.shutdown().await.unwrap();
        let reopened = build(path).await.unwrap();
        assert!(reopened.restore, "restart must recover rather than join");
        assert!(open(&reopened, "invalid-invite").await.is_err());
        reopened.shutdown().await.unwrap();
        assert!(
            build_with_setup(path, Ok("restore".into()))
                .await
                .unwrap()
                .restore
        );
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn create_after_abandoned_restore_clears_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        // Model a failed Restore: its intent is durable but no seed was saved.
        let sdk = Sdk::builder()
            .storage(Storage::at(path).unwrap())
            .build()
            .await
            .unwrap();
        remember_restore(path).unwrap();
        sdk.shutdown().await.unwrap();
        let created = build_with_setup(path, Ok("create".into())).await.unwrap();
        assert!(created.has_mnemonic());
        assert!(!created.restore);
        assert!(!restore_marker(path).try_exists().unwrap());
        created.shutdown().await.unwrap();
        let reopened = build_with_setup(path, Err(std::env::VarError::NotPresent))
            .await
            .unwrap();
        assert!(!reopened.restore);
    }
}
