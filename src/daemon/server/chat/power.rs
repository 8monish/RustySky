//! No shell interpolation, no user/model supplied commands, no forced close.
use super::After;
use std::{io, path::PathBuf};
use tokio::process::Command;

#[cfg(windows)]
fn command(action: After) -> io::Result<Command> {
    use windows_sys::Win32::System::{
        SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW,
    };
    let mut path = [0u16; 1024];
    let size = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if size == 0 || size >= path.len() {
        return Err(io::Error::last_os_error());
    }
    let system =
        PathBuf::from(String::from_utf16(&path[..size]).map_err(|_| io::ErrorKind::InvalidData)?);
    let mut cmd = match action {
        After::Shutdown => {
            // A nonzero shutdown.exe timeout implies /f. The cancelable timer
            // lives in the app, and only a non-forcing request leaves it.
            let mut cmd = Command::new(system.join("shutdown.exe"));
            cmd.args(["/s", "/t", "0"]);
            cmd
        }
        After::Sleep => {
            let mut cmd = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
            cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command",
                "Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop; if (-not [System.Windows.Forms.Application]::SetSuspendState([System.Windows.Forms.PowerState]::Suspend,$false,$false)) { exit 1 }"]);
            cmd
        }
        After::Nothing => return Err(io::ErrorKind::InvalidInput.into()),
    };
    cmd.creation_flags(CREATE_NO_WINDOW);
    Ok(cmd)
}

#[cfg(not(windows))]
fn command(action: After) -> io::Result<Command> {
    let (path, args): (&str, &[&str]) = match action {
        #[cfg(target_os = "macos")]
        After::Shutdown => (
            "/usr/bin/osascript",
            &["-e", "tell application \"System Events\" to shut down"],
        ),
        #[cfg(target_os = "macos")]
        After::Sleep => ("/usr/bin/pmset", &["sleepnow"]),
        #[cfg(not(target_os = "macos"))]
        After::Shutdown => ("/usr/bin/systemctl", &["poweroff"]),
        #[cfg(not(target_os = "macos"))]
        After::Sleep => ("/usr/bin/systemctl", &["suspend"]),
        After::Nothing => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let mut cmd = Command::new(PathBuf::from(path));
    cmd.args(args);
    Ok(cmd)
}

pub(super) async fn perform(action: After) -> io::Result<()> {
    let cmd = command(action)?;
    #[cfg(test)]
    {
        drop(cmd);
        Ok(())
    }
    #[cfg(not(test))]
    {
        use std::process::Stdio;
        let status = {
            let mut cmd = cmd;
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await?
        };
        if status.success() {
            Ok(())
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn power_requests_are_fixed_and_opt_in() {
        assert!(command(After::Nothing).is_err());
        for action in [After::Shutdown, After::Sleep] {
            let cmd = command(action).unwrap();
            assert!(!cmd.as_std().get_program().is_empty());
            #[cfg(windows)]
            {
                let args = cmd
                    .as_std()
                    .get_args()
                    .map(|a| a.to_string_lossy())
                    .collect::<Vec<_>>();
                if action == After::Shutdown {
                    assert_eq!(args, ["/s", "/t", "0"]);
                } else {
                    assert!(args.last().unwrap().contains("Suspend,$false,$false"));
                }
            }
        }
    }
}
