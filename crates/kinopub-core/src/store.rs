//! Where the token lives: Windows' Credential Manager (a generic credential
//! of this user, readable by nobody else), or memory for tests.
use crate::{Error, Result, Token};
use std::sync::Mutex;

pub trait TokenStore: Send + Sync {
    fn load(&self) -> Result<Option<Token>>;
    fn save(&self, token: &Token) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

/// A token only for this run.
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<Token>>);

impl TokenStore for MemoryStore {
    fn load(&self) -> Result<Option<Token>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, token: &Token) -> Result<()> {
        *self.0.lock().unwrap() = Some(token.clone());
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// The token in Credential Manager under `target`.
pub struct CredentialStore {
    target: Vec<u16>,
}

impl CredentialStore {
    pub fn new(target: &str) -> Self {
        Self { target: target.encode_utf16().chain([0]).collect() }
    }
}

impl Default for CredentialStore {
    fn default() -> Self {
        Self::new("kinopub:token")
    }
}

#[cfg(windows)]
impl TokenStore for CredentialStore {
    fn load(&self) -> Result<Option<Token>> {
        use windows_sys::Win32::{
            Foundation::{ERROR_NOT_FOUND, GetLastError},
            Security::Credentials::{CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW},
        };
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name; on success `cred` is freed below.
        if unsafe { CredReadW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 {
            let e = unsafe { GetLastError() };
            return if e == ERROR_NOT_FOUND { Ok(None) } else { Err(Error::Store(format!("CredReadW: {e}"))) };
        }
        let bytes = unsafe {
            let c = &*cred;
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
        };
        unsafe { CredFree(cred.cast()) };
        serde_json::from_slice(&bytes).map(Some).map_err(|e| Error::Store(e.to_string()))
    }

    fn save(&self, token: &Token) -> Result<()> {
        use windows_sys::Win32::{
            Foundation::GetLastError,
            Security::Credentials::{CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW},
        };
        let mut blob = serde_json::to_vec(token).map_err(|e| Error::Store(e.to_string()))?;
        let mut user: Vec<u16> = "kino.pub".encode_utf16().chain([0]).collect();
        let mut target = self.target.clone();
        // SAFETY: every pointer outlives the call.
        let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
        cred.Type = CRED_TYPE_GENERIC;
        cred.TargetName = target.as_mut_ptr();
        cred.UserName = user.as_mut_ptr();
        cred.CredentialBlobSize = blob.len() as u32;
        cred.CredentialBlob = blob.as_mut_ptr();
        cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
        if unsafe { CredWriteW(&cred, 0) } == 0 {
            return Err(Error::Store(format!("CredWriteW: {}", unsafe { GetLastError() })));
        }
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        use windows_sys::Win32::{
            Foundation::{ERROR_NOT_FOUND, GetLastError},
            Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW},
        };
        if unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let e = unsafe { GetLastError() };
            if e != ERROR_NOT_FOUND {
                return Err(Error::Store(format!("CredDeleteW: {e}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn credential_round_trip() {
        let store = CredentialStore::new("kinopub:test-token");
        let t = Token { access: "a".into(), refresh: "r".into(), expires_at: 42 };
        store.save(&t).unwrap();
        assert_eq!(store.load().unwrap(), Some(t));
        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        store.clear().unwrap();
    }
}
