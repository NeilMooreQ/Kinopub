//! macOS' default sound output: its device id, asked of Core Audio.
use std::ffi::c_void;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
}

/// The system's sound devices (nothing to hold on macOS).
pub struct Outputs;

impl Outputs {
    pub fn new() -> Option<Self> {
        Some(Self)
    }

    /// The default output's id; none when there is no output at all.
    pub fn default_id(&self) -> Option<String> {
        // kAudioHardwarePropertyDefaultOutputDevice, global scope, main element.
        let address = Address { selector: u32::from_be_bytes(*b"dOut"), scope: u32::from_be_bytes(*b"glob"), element: 0 };
        let (mut id, mut size) = (0u32, size_of::<u32>() as u32);
        // SAFETY: the system object (1) asked for a u32 into a u32.
        let r = unsafe { AudioObjectGetPropertyData(1, &address, 0, std::ptr::null(), &mut size, (&mut id as *mut u32).cast()) };
        (r == 0 && id != 0).then(|| id.to_string())
    }
}
