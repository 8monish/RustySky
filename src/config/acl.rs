//! Owner-only access for private files. A file is private when the current user
//! owns it, it inherits nothing, and no entry names anybody else.
use std::{io, os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION,
        AclSizeInformation, AddAccessAllowedAceEx,
        Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT, SetNamedSecurityInfoW},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation, GetLengthSid,
        GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
const FULL_CONTROL: u32 = 0x001f_01ff;

fn win(ok: i32) -> io::Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn code(status: u32) -> io::Result<()> {
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

/// Keeps the token data alive for as long as the SID inside it is used. The
/// words keep the structures aligned.
struct User(Vec<u64>);

impl User {
    fn current() -> io::Result<Self> {
        unsafe {
            let mut token = null_mut();
            win(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let mut len = 0;
            // The first call only reports the size.
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
            let mut data = vec![0u64; (len as usize).div_ceil(8).max(1)];
            let read = win(GetTokenInformation(
                token,
                TokenUser,
                data.as_mut_ptr().cast(),
                len,
                &mut len,
            ));
            CloseHandle(token);
            read?;
            Ok(Self(data))
        }
    }

    fn sid(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Replace every entry with full control for the current user.
pub(super) fn restrict(path: &Path) -> io::Result<()> {
    let user = User::current()?;
    unsafe {
        let size = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() - size_of::<u32>()
            + GetLengthSid(user.sid()) as usize;
        let mut buffer = vec![0u32; size.div_ceil(4)];
        let acl: *mut ACL = buffer.as_mut_ptr().cast();
        win(InitializeAcl(acl, (buffer.len() * 4) as u32, ACL_REVISION))?;
        win(AddAccessAllowedAceEx(
            acl,
            ACL_REVISION,
            0,
            FULL_CONTROL,
            user.sid(),
        ))?;
        code(SetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            user.sid(),
            null_mut(),
            acl,
            null_mut(),
        ))?;
    }
    check(path)
}

pub(super) fn check(path: &Path) -> io::Result<()> {
    if is_private(path)? {
        return Ok(());
    }
    Err(io::ErrorKind::PermissionDenied.into())
}

fn is_private(path: &Path) -> io::Result<bool> {
    let user = User::current()?;
    unsafe {
        let (mut owner, mut acl, mut raw) = (null_mut(), null_mut(), null_mut());
        code(GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut raw,
        ))?;
        let descriptor = Descriptor(raw);
        let (mut control, mut revision) = (0, 0);
        win(GetSecurityDescriptorControl(
            descriptor.0,
            &mut control,
            &mut revision,
        ))?;
        // A missing list grants everyone access.
        if acl.is_null()
            || owner.is_null()
            || control & SE_DACL_PROTECTED == 0
            || EqualSid(owner, user.sid()) == 0
        {
            return Ok(false);
        }
        let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        win(GetAclInformation(
            acl,
            (&raw mut info).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        ))?;
        for index in 0..info.AceCount {
            let mut ace = null_mut();
            win(GetAce(acl, index, &mut ace))?;
            // Other entry kinds store their SID elsewhere. None belongs here.
            if !matches!(
                (*ace.cast::<ACE_HEADER>()).AceType,
                ACCESS_ALLOWED | ACCESS_DENIED
            ) {
                return Ok(false);
            }
            let sid = &raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart;
            if EqualSid(sid.cast(), user.sid()) == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn icacls(path: &Path, args: &[&str]) {
        let output = Command::new("icacls")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn only_a_file_closed_to_everyone_else_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private 键.txt");
        fs::write(&path, "text").unwrap();
        // A new file inherits from its folder.
        assert!(check(&path).is_err());
        restrict(&path).unwrap();
        check(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "text");

        // S-1-1-0 is Everyone. A deny entry for them is still not ours.
        icacls(&path, &["/grant", "*S-1-1-0:R"]);
        assert!(check(&path).is_err());
        restrict(&path).unwrap();
        icacls(&path, &["/deny", "*S-1-1-0:W"]);
        assert!(check(&path).is_err());
        restrict(&path).unwrap();
        icacls(&path, &["/inheritance:e"]);
        assert!(check(&path).is_err());

        assert!(check(&dir.path().join("missing")).is_err());
    }
}
