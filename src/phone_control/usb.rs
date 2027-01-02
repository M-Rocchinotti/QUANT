//! Finds a plugged in phone which adb can't see, because Windows has no driver.
use windows_sys::Win32::{Devices::DeviceAndDriverInstallation::*, Foundation::INVALID_HANDLE_VALUE};

/// The USB class of the debugging interface of Android.
fn debugging_interface(ids: &str) -> bool {
    ids.to_ascii_lowercase().contains("class_ff&subclass_42&prot_01")
}
pub fn phone_without_driver() -> bool {
    unsafe {
        let usb = windows_sys::w!("USB");
        let list = SetupDiGetClassDevsW(std::ptr::null(), usb, std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_ALLCLASSES);
        if list == INVALID_HANDLE_VALUE as isize {
            return false;
        }
        let mut info = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        let mut found = false;
        let mut index = 0;
        while !found && SetupDiEnumDeviceInfo(list, index, &mut info) != 0 {
            index += 1;
            let (mut status, mut problem) = (0, 0);
            if CM_Get_DevNode_Status(&mut status, &mut problem, info.DevInst, 0) != CR_SUCCESS || problem == 0 {
                continue;
            }
            let mut ids = [0u16; 512];
            let size = size_of_val(&ids) as u32;
            if SetupDiGetDeviceRegistryPropertyW(list, &info, SPDRP_COMPATIBLEIDS, std::ptr::null_mut(), ids.as_mut_ptr().cast(), size, std::ptr::null_mut()) != 0 {
                found = debugging_interface(&String::from_utf16_lossy(&ids));
            }
        }
        SetupDiDestroyDeviceInfoList(list);
        found
    }
}
#[test]
fn only_the_debugging_interface_counts() {
    assert!(debugging_interface("USB\\Class_FF&SubClass_42&Prot_01\0USB\\Class_ff&SubClass_42\0"));
    assert!(!debugging_interface("USB\\Class_FF&SubClass_42&Prot_03\0USB\\Class_08\0"));
    // Only looks, on whatever PC this runs.
    let _ = phone_without_driver();
}
