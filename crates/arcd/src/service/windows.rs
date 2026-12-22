//! Windows Task Scheduler XML rendering, `schtasks` lifecycle, and Start Menu AUMID shortcut.

#![cfg_attr(not(windows), allow(dead_code))]

use std::path::Path;

use super::escape_xml;
#[cfg(windows)]
use super::run_manager;

#[cfg(windows)]
const TASK_NAME: &str = "Arc\\arcd";
#[cfg(windows)]
const WINDOWS_AUMID: &str = "Arc.Share";

/// Formats a Windows `UserId` without a spurious leading `\` when `USERDOMAIN` is empty.
pub(super) fn format_windows_user_id(domain: Option<&str>, username: Option<&str>) -> String {
    let domain = domain.map(str::trim).unwrap_or_default();
    let user = username.map(str::trim).unwrap_or_default();
    if domain.is_empty() {
        user.to_owned()
    } else if user.is_empty() {
        domain.to_owned()
    } else {
        format!("{domain}\\{user}")
    }
}

/// Escapes quotes and trailing backslashes for a `"..."`-quoted Windows command-line argument.
pub(super) fn escape_windows_quoted_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut backslashes: usize = 0;
    for ch in raw.chars() {
        if ch == '\\' {
            backslashes = backslashes.saturating_add(1);
            out.push('\\');
        } else if ch == '"' {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push('\\');
            out.push('"');
            backslashes = 0;
        } else {
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out
}

/// Quotes a Task Scheduler `<Command>` path if it contains whitespace.
pub(super) fn format_windows_command(raw: &str) -> String {
    let escaped = escape_windows_quoted_arg(raw);
    if raw.contains(' ') || raw.contains('\t') {
        format!("\"{escaped}\"")
    } else {
        escaped
    }
}

/// Task Scheduler definition, encoded as UTF-16LE with BOM as `schtasks` expects.
pub(super) fn render_task_xml(daemon_bin: &Path, data_dir: &Path) -> Vec<u8> {
    let exe = escape_xml(&format_windows_command(&daemon_bin.to_string_lossy()));
    let dir = escape_xml(&escape_windows_quoted_arg(&data_dir.to_string_lossy()));
    let domain = std::env::var("USERDOMAIN").ok();
    let username = std::env::var("USERNAME").ok();
    let user = escape_xml(&format_windows_user_id(
        domain.as_deref(),
        username.as_deref(),
    ));
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
           <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>\r\n\
           <Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType></Principal></Principals>\r\n\
           <Settings><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
         <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit></Settings>\r\n\
           <Actions Context=\"Author\"><Exec><Command>{exe}</Command><Arguments>--data-dir &quot;{dir}&quot;</Arguments></Exec></Actions>\r\n\
         </Task>\r\n"
    );
    std::iter::once(0xFEFF)
        .chain(xml.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(windows)]
pub(super) fn activate_service(service_path: &Path, daemon_bin: &Path) -> anyhow::Result<String> {
    run_manager(
        "schtasks",
        &[
            "/Create".as_ref(),
            "/TN".as_ref(),
            TASK_NAME.as_ref(),
            "/XML".as_ref(),
            service_path.as_os_str(),
            "/F".as_ref(),
        ],
    )?;
    if let Err(err) = register_windows_aumid_and_shortcut(daemon_bin) {
        tracing::warn!(
            error = %err,
            "failed registering Windows Start Menu shortcut / AUMID (toast alerts will fall back)"
        );
    }
    Ok(format!("registered scheduled task {TASK_NAME}"))
}

#[cfg(windows)]
pub(super) fn deactivate_service(_service_path: &Path) -> anyhow::Result<()> {
    remove_windows_aumid_and_shortcut();
    run_manager(
        "schtasks",
        &[
            "/Delete".as_ref(),
            "/TN".as_ref(),
            TASK_NAME.as_ref(),
            "/F".as_ref(),
        ],
    )
}

/// Registers `HKCU\Software\Classes\AppUserModelId\Arc.Share` and creates/updates the
/// Start Menu `Arc.lnk` shortcut so Windows toast notifications display "Arc".
#[cfg(windows)]
fn register_windows_aumid_and_shortcut(daemon_bin: &Path) -> anyhow::Result<()> {
    let script = r"
$ErrorActionPreference = 'Stop'
$aumidKey = 'HKCU:\Software\Classes\AppUserModelId\' + $env:ARC_AUMID
New-Item -Path $aumidKey -Force | Out-Null
New-ItemProperty -Path $aumidKey -Name 'DisplayName' -Value 'Arc' -PropertyType String -Force | Out-Null
if ($env:APPDATA) {
    $programs = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
    if (Test-Path $programs) {
        $lnk = Join-Path $programs 'Arc.lnk'
        $shell = New-Object -ComObject WScript.Shell
        $sc = $shell.CreateShortcut($lnk)
        $sc.TargetPath = $env:ARC_DAEMON_EXE
        $sc.Description = 'Arc peer-to-peer file sharing'
        $sc.Save()
    }
}
";
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("ARC_AUMID", WINDOWS_AUMID)
        .env("ARC_DAEMON_EXE", daemon_bin)
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("AUMID registration failed: {}", stderr.trim());
    }
    Ok(())
}

#[cfg(windows)]
fn remove_windows_aumid_and_shortcut() {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let lnk = std::path::PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Arc.lnk");
        let _ = std::fs::remove_file(lnk);
    }
    let script = r"
$aumidKey = 'HKCU:\Software\Classes\AppUserModelId\' + $env:ARC_AUMID
if (Test-Path $aumidKey) { Remove-Item -Path $aumidKey -Recurse -Force }
";
    let _ = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("ARC_AUMID", WINDOWS_AUMID)
        .output();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_user_id_omits_leading_backslash_without_domain() {
        assert_eq!(format_windows_user_id(None, Some("alice")), "alice");
        assert_eq!(format_windows_user_id(Some(""), Some("alice")), "alice");
        assert_eq!(
            format_windows_user_id(Some("CORP"), Some("alice")),
            "CORP\\alice"
        );
    }

    #[test]
    fn windows_arg_escapes_trailing_backslash_and_quotes_command_with_spaces() {
        assert_eq!(
            escape_windows_quoted_arg(r"C:\Users\alice\arc\"),
            r"C:\Users\alice\arc\\"
        );
        assert_eq!(
            format_windows_command(r"C:\Program Files\Arc\arcd.exe"),
            r#""C:\Program Files\Arc\arcd.exe""#
        );
        assert_eq!(
            format_windows_command(r"C:\Arc\arcd.exe"),
            r"C:\Arc\arcd.exe"
        );
    }
}
