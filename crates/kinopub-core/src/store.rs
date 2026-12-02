//! Where the token lives: Windows' Credential Manager (a generic credential
//! of this user, readable by nobody else), macOS' login keychain (a generic
//! password), or memory for tests.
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

/// The keychain's few C calls (Security.framework). The older SecKeychain
/// API: plain buffers, no dictionaries to build; it still serves the login
/// keychain.
#[cfg(target_os = "macos")]
mod keychain {
    use std::ffi::c_void;
    pub type Status = i32;
    pub const NOT_FOUND: Status = -25300;
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        pub fn SecKeychainFindGenericPassword(kc: *const c_void, sl: u32, s: *const u8, al: u32, a: *const u8, len: *mut u32, data: *mut *mut c_void, item: *mut *mut c_void) -> Status;
        pub fn SecKeychainAddGenericPassword(kc: *const c_void, sl: u32, s: *const u8, al: u32, a: *const u8, len: u32, data: *const c_void, item: *mut *mut c_void) -> Status;
        pub fn SecKeychainItemModifyAttributesAndData(item: *mut c_void, attrs: *const c_void, len: u32, data: *const c_void) -> Status;
        pub fn SecKeychainItemDelete(item: *mut c_void) -> Status;
        pub fn SecKeychainItemFreeContent(attrs: *const c_void, data: *mut c_void) -> Status;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFRelease(cf: *const c_void);
    }
}

#[cfg(target_os = "macos")]
impl CredentialStore {
    /// The service's name (UTF-8, without the NUL) and the account.
    fn names(&self) -> (String, &'static str) {
        (String::from_utf16_lossy(&self.target[..self.target.len() - 1]), "kino.pub")
    }

    /// The keychain item and (with `data`) its secret; none when there is none.
    fn find(&self, data: bool) -> Result<Option<(*mut std::ffi::c_void, Vec<u8>)>> {
        use keychain::*;
        let (service, account) = self.names();
        let (mut len, mut bytes, mut item) = (0u32, std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: lengths given with the buffers; what comes back is freed
        // here (the secret) or by the caller (the item, CFRelease).
        let r = unsafe {
            SecKeychainFindGenericPassword(
                std::ptr::null(),
                service.len() as u32,
                service.as_ptr(),
                account.len() as u32,
                account.as_ptr(),
                if data { &mut len } else { std::ptr::null_mut() },
                if data { &mut bytes } else { std::ptr::null_mut() },
                &mut item,
            )
        };
        if r == NOT_FOUND {
            return Ok(None);
        }
        if r != 0 {
            return Err(Error::Store(format!("SecKeychainFindGenericPassword: {r}")));
        }
        let mut secret = Vec::new();
        if data && !bytes.is_null() {
            secret = unsafe { std::slice::from_raw_parts(bytes as *const u8, len as usize) }.to_vec();
            unsafe { SecKeychainItemFreeContent(std::ptr::null(), bytes) };
        }
        Ok(Some((item, secret)))
    }
}

#[cfg(target_os = "macos")]
impl TokenStore for CredentialStore {
    fn load(&self) -> Result<Option<Token>> {
        let Some((item, bytes)) = self.find(true)? else { return Ok(None) };
        unsafe { keychain::CFRelease(item) };
        serde_json::from_slice(&bytes).map(Some).map_err(|e| Error::Store(e.to_string()))
    }

    fn save(&self, token: &Token) -> Result<()> {
        use keychain::*;
        let blob = serde_json::to_vec(token).map_err(|e| Error::Store(e.to_string()))?;
        let r = match self.find(false)? {
            Some((item, _)) => {
                // SAFETY: the item found above, released after.
                let r = unsafe { SecKeychainItemModifyAttributesAndData(item, std::ptr::null(), blob.len() as u32, blob.as_ptr().cast()) };
                unsafe { CFRelease(item) };
                r
            }
            None => {
                let (service, account) = self.names();
                // SAFETY: every buffer with its length, alive for the call.
                unsafe {
                    SecKeychainAddGenericPassword(
                        std::ptr::null(),
                        service.len() as u32,
                        service.as_ptr(),
                        account.len() as u32,
                        account.as_ptr(),
                        blob.len() as u32,
                        blob.as_ptr().cast(),
                        std::ptr::null_mut(),
                    )
                }
            }
        };
        if r != 0 {
            return Err(Error::Store(format!("keychain: {r}")));
        }
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let Some((item, _)) = self.find(false)? else { return Ok(()) };
        // SAFETY: the item found above, released after.
        let r = unsafe { keychain::SecKeychainItemDelete(item) };
        unsafe { keychain::CFRelease(item) };
        if r != 0 {
            return Err(Error::Store(format!("SecKeychainItemDelete: {r}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "macos"))]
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
