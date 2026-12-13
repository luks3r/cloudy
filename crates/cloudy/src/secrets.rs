//! Secret stores for `cloudy setup`: the OS credential store (macOS
//! Keychain via `security`, Linux Secret Service via `secret-tool`) and
//! Proton Pass (`pass-cli`). Values never go to our output.

use std::{
    io::Write,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};

/// Credential store entries under one service.
pub struct Keychain<'a> {
    pub service: &'a str,
}

impl Keychain<'_> {
    pub fn get(&self, account: &str) -> Option<String> {
        let out = if cfg!(target_os = "macos") {
            Command::new("/usr/bin/security")
                .args([
                    "find-generic-password",
                    "-s",
                    self.service,
                    "-a",
                    account,
                    "-w",
                ])
                .stderr(Stdio::null())
                .output()
        } else {
            Command::new("secret-tool")
                .args(["lookup", "service", self.service, "account", account])
                .stderr(Stdio::null())
                .output()
        }
        .ok()?;
        let v = String::from_utf8(out.stdout).ok()?;
        let v = v.trim_end_matches(['\n', '\r']);
        (out.status.success() && !v.is_empty()).then(|| v.to_owned())
    }

    pub fn set(&self, account: &str, label: &str, value: &str) -> Result<()> {
        let status = if cfg!(target_os = "macos") {
            // `security` takes the value only as an argument (or a tty prompt).
            Command::new("/usr/bin/security")
                .args([
                    "add-generic-password",
                    "-U",
                    "-s",
                    self.service,
                    "-a",
                    account,
                ])
                .args(["-l", label, "-w", value])
                .status()
        } else {
            let mut child = Command::new("secret-tool")
                .args(["store", "--label", label, "service", self.service])
                .args(["account", account])
                .stdin(Stdio::piped())
                .spawn()
                .context("spawn secret-tool")?;
            child
                .stdin
                .take()
                .context("secret-tool stdin")?
                .write_all(value.as_bytes())?;
            child.wait()
        }
        .context("store secret")?;
        ensure!(status.success(), "storing {account} failed: {status}");
        Ok(())
    }
}

/// One Proton Pass item.
pub struct ProtonPass<'a> {
    pub vault: &'a str,
    pub item: &'a str,
}

impl ProtonPass<'_> {
    fn cli() -> Command {
        Command::new("pass-cli")
    }

    /// Logs in (interactive) unless a session exists.
    pub fn login() -> Result<()> {
        let ok = Self::cli()
            .arg("info")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("spawn pass-cli (Proton Pass CLI); is it installed?")?
            .success();
        if !ok {
            let status = Self::cli().arg("login").status()?;
            ensure!(status.success(), "pass-cli login failed");
        }
        Ok(())
    }

    pub fn get_from(&self, item: &str, field: &str) -> Option<String> {
        let out = Self::cli()
            .args([
                "item",
                "view",
                "--vault-name",
                self.vault,
                "--item-title",
                item,
            ])
            .args(["--field", field])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let v = String::from_utf8(out.stdout).ok()?;
        let v = v.trim();
        (out.status.success() && !v.is_empty()).then(|| v.to_owned())
    }

    pub fn get(&self, field: &str) -> Option<String> {
        self.get_from(self.item, field)
    }

    pub fn set(&self, field: &str, value: &str) -> Result<()> {
        let status = Self::cli()
            .args([
                "item",
                "update",
                "--vault-name",
                self.vault,
                "--item-title",
                self.item,
            ])
            .args([
                "--field-type",
                "hidden",
                "--field",
                &format!("{field}={value}"),
            ])
            .stdout(Stdio::null())
            .status()?;
        ensure!(status.success(), "saving {field} to Proton Pass failed");
        Ok(())
    }

    /// New login item with `password` and hidden extra fields; via stdin, so
    /// the secrets never show in a process list.
    pub fn create(&self, password: &str, fields: &[(&str, &str)]) -> Result<()> {
        let extra: Vec<_> = fields
            .iter()
            .map(|(t, v)| serde_json::json!({"title": t, "kind": "hidden", "value": v}))
            .collect();
        let template = serde_json::json!({
            "title": self.item, "username": null, "email": null, "password": password,
            "totp_uri": null, "urls": [], "extra_fields": extra,
        });
        let mut child = Self::cli()
            .args(["item", "create", "login", "--vault-name", self.vault])
            .args(["--from-template", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        child
            .stdin
            .take()
            .context("pass-cli stdin")?
            .write_all(template.to_string().as_bytes())?;
        ensure!(
            child.wait()?.success(),
            "creating the Proton Pass item failed"
        );
        Ok(())
    }
}
