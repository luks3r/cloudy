//! `cloudy setup`: once per machine, interactive, safe to repeat. The first
//! machine generates the secrets into one Proton Pass item (`[setup]`);
//! every other machine reads them back. Then: Google Drive remote (own OAuth
//! client, saved sign-in), secrets into the OS credential store, the restic
//! repository (created if missing), the archive key check. Never deletes or
//! replaces an existing secret, remote or repository.

use std::{
    io::{BufRead, IsTerminal, Write},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use cloudy_core::{
    config::{Config, Encryption, SetupConfig},
    ports::{ArchiveStore, Probe, Snapshots, StoreError},
    remote::{Profile, Remote},
};

use crate::{
    rclone::{self, RcloneStore},
    restic::Restic,
    secrets::{Keychain, ProtonPass},
    state_file::random_hex,
};

/// Keychain accounts and Proton Pass fields of each secret.
const RESTIC: (&str, &str) = ("restic-password", "password");
const ARCHIVE: (&str, &str) = ("archive-password", "archive_password");
const SALT: (&str, &str) = ("archive-salt", "archive_salt");

pub fn run(cfg: &Config, restic: Option<&Restic>) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal(),
        "setup is interactive; run it in a terminal"
    );
    let s = cfg.setup.as_ref().context("no [setup] section in config")?;

    step("Proton Pass");
    ProtonPass::login()?;
    let pass = ProtonPass {
        vault: &s.proton_pass_vault,
        item: &s.proton_pass_item,
    };
    if pass.get(RESTIC.1).is_some() {
        println!(
            "using secrets from Proton Pass item \"{}\"",
            s.proton_pass_item
        );
    } else {
        println!(
            "creating Proton Pass item \"{}\" with new random secrets",
            s.proton_pass_item
        );
        pass.create(
            &random_hex(32)?,
            &[(ARCHIVE.1, &random_hex(32)?), (SALT.1, &random_hex(32)?)],
        )?;
    }
    let secret = |field: &str| {
        pass.get(field)
            .with_context(|| format!("Proton Pass item has no field {field}"))
    };

    step("Google Drive");
    for r in cfg.remotes() {
        drive_remote(r, s, &pass)?;
    }
    restrict_rclone_conf()?;

    step("Credential store");
    let keychain = Keychain {
        service: &s.keychain_service,
    };
    let mut wanted = Vec::new();
    if let Some(b) = &cfg.backup {
        wanted.push((RESTIC, Some(&b.password_command)));
    }
    if let Some(a) = &cfg.archive
        && let Encryption::Crypt {
            password_command,
            salt_command,
        } = &a.encryption
    {
        wanted.push((ARCHIVE, Some(password_command)));
        if salt_command.is_some() {
            wanted.push((SALT, salt_command.as_ref()));
        }
    }
    for ((account, field), command) in wanted {
        let value = secret(field)?;
        match keychain.get(account) {
            None => keychain.set(account, &format!("cloudy {account}"), &value)?,
            Some(v) if v == value => {}
            Some(_) => bail!(
                "{} holds a different {account} than Proton Pass; fix one of them by hand",
                s.keychain_service
            ),
        }
        if let Some(c) = command {
            ensure!(
                rclone::password(c).ok().as_deref() == Some(value.as_str()),
                "the config's command for {account} does not print the stored value: {c}"
            );
        }
        println!("{account}: stored");
    }

    if let Some(r) = restic {
        step("Backup repository");
        match r.probe() {
            Probe::Ready => println!("repository found, password matches"),
            Probe::NoRepository => {
                r.init()?;
                println!("repository created");
            }
            Probe::WrongPassword => {
                bail!("the password in Proton Pass does not open the repository")
            }
            Probe::PasswordUnavailable(e) | Probe::Unreachable(e) => {
                bail!("cannot open the repository: {e}")
            }
        }
    }

    if let Some(a) = &cfg.archive {
        step("Archive");
        match RcloneStore::open(a)?.identify(false) {
            Ok(Some(id)) => println!("archive {id} found, key matches"),
            Ok(None) => println!("archive is empty; the first `cloudy archive run` creates it"),
            Err(StoreError::WrongKey(at)) => {
                bail!("{at} has data the key cannot read: wrong archive password or salt")
            }
            Err(e) => return Err(e.into()),
        }
    }

    step("Done");
    println!("Scheduled jobs and the mount start through the Home Manager module.");
    if cfg!(target_os = "macos") {
        println!(
            "macOS: backups of protected folders need Full Disk Access for CloudyRunner.app\n\
             (System Settings > Privacy & Security > Full Disk Access); opening it now."
        );
        let _ = Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
            .status();
    }
    Ok(())
}

fn step(name: &str) {
    println!("\n== {name}");
}

fn remote_exists(name: &str) -> Result<bool> {
    let out = Command::new("rclone")
        .arg("listremotes")
        .output()
        .context("spawn rclone")?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|l| l == format!("{name}:")))
}

/// Creates the Drive remote unless it exists: own OAuth client (from Proton
/// Pass, or made once now), saved sign-in or a browser sign-in that is then
/// saved for the other machines.
fn drive_remote(r: &Remote, s: &SetupConfig, pass: &ProtonPass) -> Result<()> {
    let name = &r.rclone_remote;
    if name.starts_with(':') || remote_exists(name)? {
        println!("remote \"{name}\" exists");
        return Ok(());
    }
    ensure!(
        r.profile == Profile::Gdrive,
        "remote \"{name}\" is missing; create it with `rclone config`"
    );
    let account = s.google_account_item.as_deref().and_then(|i| {
        pass.get_from(i, "email")
            .or_else(|| pass.get_from(i, "username"))
    });
    println!(
        "Google account: {}",
        account.as_deref().unwrap_or("the one you use for backups")
    );
    if pass.get("drive_client_id").is_none() {
        create_oauth_client(pass)?;
    }
    let id = pass.get("drive_client_id").context("no drive_client_id")?;
    let secret = pass
        .get("drive_client_secret")
        .context("no drive_client_secret")?;
    // Client secret and token pass through argv briefly: rclone takes
    // config values no other way. Single-user machine.
    let mut cmd = Command::new("rclone");
    cmd.args(["config", "create", name, "drive", "scope=drive.file"])
        .arg(format!("client_id={id}"))
        .arg(format!("client_secret={secret}"))
        .stdout(Stdio::null());
    if let Some(token) = pass.get("drive_token") {
        println!("reusing the saved Google sign-in");
        cmd.arg(format!("token={token}"))
            .arg("config_refresh_token=false");
        ensure!(cmd.status()?.success(), "rclone config create failed");
    } else {
        println!("Sign in in the browser window that opens.");
        ensure!(cmd.status()?.success(), "rclone config create failed");
        let dump = Command::new("rclone").args(["config", "dump"]).output()?;
        let conf: serde_json::Value = serde_json::from_slice(&dump.stdout)?;
        let token = conf
            .get(name)
            .and_then(|r| r.get("token"))
            .and_then(|t| t.as_str())
            .context("no token after sign-in")?;
        pass.set("drive_token", token)?;
    }
    let ok = Command::new("rclone")
        .args(["lsd", &format!("{name}:")])
        .stdout(Stdio::null())
        .status()?
        .success();
    ensure!(ok, "cannot reach Google Drive with the new remote");
    Ok(())
}

/// rclone's shared Google client is retired, so rclone needs its own. Once
/// ever: the id and secret then live in Proton Pass.
fn create_oauth_client(pass: &ProtonPass) -> Result<()> {
    println!(
        "
One-time Google step (about 5 minutes; never needed again after this).
The pages open in your browser; use the Google account shown above:

  1. Create a project (any name, e.g. \"rclone\"), then enable the Google Drive API.
  2. Google Auth Platform > Get started: app name \"rclone\", your email,
     Audience \"External\", finish.
  3. Data Access > Add or remove scopes: tick \".../auth/drive.file\", Save.
  4. Audience > Publish app > Confirm  (otherwise access expires after 7 days).
  5. Clients > Create client > Application type \"Desktop app\" > Create.
     Copy the Client ID and Client secret here.
"
    );
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    for url in [
        "https://console.cloud.google.com/projectcreate",
        "https://console.cloud.google.com/apis/library/drive.googleapis.com",
        "https://console.cloud.google.com/auth/overview",
    ] {
        let _ = Command::new(opener).arg(url).status();
    }
    let id = prompt("Client ID: ", false)?;
    let secret = prompt("Client secret: ", true)?;
    ensure!(
        !id.is_empty() && !secret.is_empty(),
        "client ID and secret are both required"
    );
    pass.set("drive_client_id", &id)?;
    pass.set("drive_client_secret", &secret)
}

fn prompt(label: &str, hidden: bool) -> Result<String> {
    print!("{label}");
    std::io::stdout().flush()?;
    let stty = |arg: &str| {
        let _ = Command::new("stty")
            .arg(arg)
            .stdin(Stdio::inherit())
            .status();
    };
    if hidden {
        stty("-echo");
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if hidden {
        stty("echo");
        println!();
    }
    read?;
    Ok(line.trim().to_owned())
}

/// rclone.conf holds the Drive token: owner-only.
fn restrict_rclone_conf() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let out = Command::new("rclone").args(["config", "file"]).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if let Some(path) = text.lines().last().filter(|p| p.starts_with('/')) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 600 {path}"))?;
    }
    Ok(())
}
