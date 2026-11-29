//! Windows' default sound output: its id, asked of the system by hand
//! (windows-sys has no COM interfaces; two calls do not need more).
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows_sys::core::{GUID, HRESULT, PWSTR};

const MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xBCDE0395_E52F_467C_8E3D_C4579291692E);
const IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xA95664D2_9614_4F35_A746_DE8DB63617E6);

/// The method at `index` of a COM object's table.
///
/// # Safety
/// `obj` is a live COM object whose table has that method, of type `F`.
unsafe fn method<F: Copy>(obj: *mut c_void, index: usize) -> F {
    unsafe {
        let table = *(obj as *const *const *const c_void);
        std::mem::transmute_copy(&*table.add(index))
    }
}

/// The system's list of sound devices (`IMMDeviceEnumerator`), for the
/// thread that made it.
pub struct Outputs(*mut c_void);

impl Outputs {
    pub fn new() -> Option<Self> {
        let mut list = null_mut();
        // SAFETY: COM for this thread, then the documented class and interface.
        let r = unsafe {
            CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
            CoCreateInstance(&MM_DEVICE_ENUMERATOR, null_mut(), CLSCTX_ALL, &IMM_DEVICE_ENUMERATOR, &mut list)
        };
        (r >= 0 && !list.is_null()).then_some(Self(list))
    }

    /// The default output's id; none when there
    /// is no output at all.
    pub fn default_id(&self) -> Option<String> {
        type GetDefault = unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> HRESULT;
        type GetId = unsafe extern "system" fn(*mut c_void, *mut PWSTR) -> HRESULT;
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        // SAFETY: IMMDeviceEnumerator::GetDefaultAudioEndpoint is the table's
        // fifth method, IMMDevice::GetId its sixth, Release always the third;
        // the id is a string of the system's, freed as documented.
        unsafe {
            let mut device = null_mut();
            // (eRender, eMultimedia.)
            if method::<GetDefault>(self.0, 4)(self.0, 0, 1, &mut device) < 0 || device.is_null() {
                return None;
            }
            let mut id: PWSTR = null_mut();
            let r = method::<GetId>(device, 5)(device, &mut id);
            method::<Release>(device, 2)(device);
            if r < 0 || id.is_null() {
                return None;
            }
            let len = (0..).take_while(|&i| *id.add(i) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(id, len));
            CoTaskMemFree(id.cast());
            Some(text)
        }
    }
}

impl Drop for Outputs {
    fn drop(&mut self) {
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        // SAFETY: the object made in `new`, let go once.
        unsafe { method::<Release>(self.0, 2)(self.0) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_default_output_has_an_id() {
        // (A computer with no sound output has none: nothing to check.)
        let Some(id) = super::Outputs::new().and_then(|o| o.default_id()) else { return };
        assert!(id.starts_with('{'), "{id}");
    }
}
