//! Ejecting removable drives.
//!
//! Media (memory cards, most USB sticks, discs) is locked, dismounted and
//! ejected. An external disk that Windows treats as fixed is removed as a device,
//! like "Safely Remove Hardware", which takes all of its volumes with it.

use std::ffi::c_void;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Parent, CM_Request_Device_EjectW, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    HDEVINFO, PNP_VETO_TYPE, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_EJECT_MEDIA,
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_MEDIA_REMOVAL, IOCTL_STORAGE_QUERY_PROPERTY,
    PREVENT_MEDIA_REMOVAL, PropertyStandardQuery, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
    StorageDeviceProperty,
};
use windows::core::PCWSTR;

use super::wide;

// Values of `GetDriveTypeW`.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;

// Values of `STORAGE_BUS_TYPE`.
const BUS_1394: i32 = 4;
const BUS_USB: i32 = 7;

/// Where the bus type is inside `STORAGE_DEVICE_DESCRIPTOR`.
const BUS_TYPE_OFFSET: usize = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    /// Eject the medium and keep the device.
    Media,
    /// Remove the whole device.
    Device,
}

/// `bus` is asked for only when the type of the drive does not decide.
fn method(drive_type: u32, bus: impl FnOnce() -> Option<i32>) -> Option<Method> {
    match drive_type {
        DRIVE_REMOVABLE | DRIVE_CDROM => Some(Method::Media),
        DRIVE_FIXED if matches!(bus(), Some(BUS_USB | BUS_1394)) => Some(Method::Device),
        _ => None,
    }
}

/// The letter of a path that is the root of a drive, such as `E:\`.
fn drive_letter(root: &Path) -> Option<char> {
    let text = root.to_str()?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let mut chars = text.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    matches!(chars.as_str(), ":" | r":\" | ":/").then(|| letter.to_ascii_uppercase())
}

/// An open volume or device, closed when dropped.
struct Device(HANDLE);

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the handle belongs to this value and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Device {
    /// With no access rights, a device can be asked about itself by anyone.
    fn open(name: &[u16], access: u32) -> windows::core::Result<Self> {
        // SAFETY: `name` is null terminated and outlives the call.
        unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .map(Self)
    }

    /// Sends a control code. Returns the number of bytes written to `output`.
    ///
    /// # Safety
    ///
    /// The buffers must be valid and have the layout that `code` expects.
    unsafe fn control(
        &self,
        code: u32,
        input: Option<(*const c_void, usize)>,
        output: Option<(*mut c_void, usize)>,
    ) -> windows::core::Result<u32> {
        let mut returned = 0;
        // SAFETY: each pointer comes with the size of its buffer.
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                input.map(|(pointer, _)| pointer),
                input.map_or(0, |(_, size)| size as u32),
                output.map(|(pointer, _)| pointer),
                output.map_or(0, |(_, size)| size as u32),
                Some(&mut returned),
                None,
            )
        }?;
        Ok(returned)
    }

    /// Sends a control code that has no buffers.
    fn command(&self, code: u32) -> windows::core::Result<()> {
        // SAFETY: there are no buffers.
        unsafe { self.control(code, None, None) }.map(drop)
    }

    fn bus_type(&self) -> Option<i32> {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            ..Default::default()
        };
        let mut answer = [0u8; 1024];
        // SAFETY: the query and a byte buffer are what this code expects.
        let length = unsafe {
            self.control(
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(((&raw const query).cast(), size_of_val(&query))),
                Some((answer.as_mut_ptr().cast(), answer.len())),
            )
        }
        .ok()? as usize;
        let bytes = answer[..length.min(answer.len())].get(BUS_TYPE_OFFSET..BUS_TYPE_OFFSET + 4)?;
        Some(i32::from_le_bytes(bytes.try_into().ok()?))
    }

    /// The kind and number of the physical device.
    fn number(&self) -> windows::core::Result<(u32, u32)> {
        let mut number = STORAGE_DEVICE_NUMBER::default();
        // SAFETY: the output is the structure that this code fills.
        unsafe {
            self.control(
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                None,
                Some(((&raw mut number).cast(), size_of_val(&number))),
            )
        }?;
        Ok((number.DeviceType, number.DeviceNumber))
    }
}

fn volume_name(letter: char) -> Vec<u16> {
    wide(format!(r"\\.\{letter}:"))
}

fn method_for(letter: char) -> Option<Method> {
    // Windows must stay where it is.
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    if system.starts_with(|c: char| c.eq_ignore_ascii_case(&letter)) {
        return None;
    }
    let root = wide(format!(r"{letter}:\"));
    // SAFETY: `root` is null terminated and outlives the call.
    let drive_type = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
    method(drive_type, || {
        Device::open(&volume_name(letter), 0).ok()?.bus_type()
    })
}

/// Whether [`eject`] applies to this drive root (such as `E:\`). Network drives,
/// internal disks and the system drive cannot be ejected.
pub fn is_ejectable(root: &Path) -> bool {
    drive_letter(root).and_then(method_for).is_some()
}

/// Ejects the drive with this root. Fails, leaving the drive usable, if files on
/// it are in use. Can take several seconds.
pub fn eject(root: &Path) -> Result<()> {
    let letter = drive_letter(root)
        .with_context(|| format!("{} is not the root of a drive", root.display()))?;
    match method_for(letter) {
        Some(Method::Media) => eject_media(letter),
        Some(Method::Device) => remove_device(letter),
        None => bail!("Drive {letter}: cannot be ejected"),
    }
}

fn eject_media(letter: char) -> Result<()> {
    let name = volume_name(letter);
    // Discs refuse write access.
    let volume = Device::open(&name, GENERIC_READ.0 | GENERIC_WRITE.0)
        .or_else(|_| Device::open(&name, GENERIC_READ.0))
        .with_context(|| format!("Cannot open drive {letter}:"))?;
    // Other programs often hold the volume for a moment.
    let mut locked = volume.command(FSCTL_LOCK_VOLUME);
    for _ in 0..10 {
        if locked.is_ok() {
            break;
        }
        sleep(Duration::from_millis(300));
        locked = volume.command(FSCTL_LOCK_VOLUME);
    }
    locked.with_context(|| {
        format!("Drive {letter}: is in use. Close the files on it and try again")
    })?;
    // Closing the handle releases the lock, also after a failure below.
    volume
        .command(FSCTL_DISMOUNT_VOLUME)
        .with_context(|| format!("Cannot dismount drive {letter}:"))?;
    let allow = PREVENT_MEDIA_REMOVAL {
        PreventMediaRemoval: false,
    };
    // Some devices do not support this, and then ejecting decides.
    // SAFETY: the input is the structure that this code reads.
    let _ = unsafe {
        volume.control(
            IOCTL_STORAGE_MEDIA_REMOVAL,
            Some(((&raw const allow).cast(), size_of_val(&allow))),
            None,
        )
    };
    volume
        .command(IOCTL_STORAGE_EJECT_MEDIA)
        .with_context(|| format!("Cannot eject drive {letter}:"))
}

/// A list of devices from the setup API, destroyed when dropped.
struct DeviceList(HDEVINFO);

impl Drop for DeviceList {
    fn drop(&mut self) {
        // SAFETY: the list belongs to this value and is destroyed once.
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

/// The device instance of the disk with this kind and number.
fn disk_instance(wanted: (u32, u32)) -> Result<u32> {
    // SAFETY: the class GUID is a constant.
    let list = DeviceList(unsafe {
        SetupDiGetClassDevsW(
            Some(&GUID_DEVINTERFACE_DISK),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }?);
    for index in 0.. {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `interface` carries its size.
        let next = unsafe {
            SetupDiEnumDeviceInterfaces(
                list.0,
                None,
                &GUID_DEVINTERFACE_DISK,
                index,
                &mut interface,
            )
        };
        // An error ends the list.
        if next.is_err() {
            break;
        }
        // Words keep the buffer aligned for the structure.
        let mut buffer = [0u32; 512];
        let detail = buffer
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        let mut device = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `detail` points to a buffer of the size that is passed, and
        // `cbSize` is the size of the fixed part, as the function requires. The
        // path that it writes ends with a null inside the zeroed buffer.
        let path: Vec<u16> = unsafe {
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                list.0,
                &interface,
                Some(detail),
                size_of_val(&buffer) as u32,
                None,
                Some(&mut device),
            )
            .is_err()
            {
                continue;
            }
            let text = PCWSTR((&raw const (*detail).DevicePath).cast::<u16>());
            text.as_wide().iter().copied().chain([0]).collect()
        };
        if Device::open(&path, 0).and_then(|disk| disk.number()).ok() == Some(wanted) {
            return Ok(device.DevInst);
        }
    }
    bail!("Cannot find the device of this drive")
}

fn remove_device(letter: char) -> Result<()> {
    // The handle is closed at the end of the statement, or it would block the removal.
    let number = Device::open(&volume_name(letter), 0)
        .and_then(|volume| volume.number())
        .with_context(|| format!("Cannot open drive {letter}:"))?;
    let disk = disk_instance(number)?;
    let mut parent = 0;
    // SAFETY: `parent` receives the device instance above the disk.
    let found = unsafe { CM_Get_Parent(&mut parent, disk, 0) };
    ensure!(
        found == CR_SUCCESS,
        "Cannot find the device of drive {letter}:"
    );
    let mut veto = PNP_VETO_TYPE::default();
    let mut blocker = [0u16; 260];
    // Asking for the veto keeps Windows from showing a message of its own.
    // SAFETY: the buffers are valid for the call.
    let result =
        unsafe { CM_Request_Device_EjectW(parent, Some(&mut veto), Some(&mut blocker), 0) };
    ensure!(
        result == CR_SUCCESS && veto == PNP_VETO_TYPE::default(),
        "Drive {letter}: is in use. Close the files on it and try again"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn only_removable_drives_are_ejectable() {
        let unasked = || panic!("the bus does not matter");
        assert_eq!(method(DRIVE_REMOVABLE, unasked), Some(Method::Media));
        assert_eq!(method(DRIVE_CDROM, unasked), Some(Method::Media));
        assert_eq!(method(DRIVE_FIXED, || Some(BUS_USB)), Some(Method::Device));
        assert_eq!(method(DRIVE_FIXED, || Some(11)), None);
        assert_eq!(method(DRIVE_FIXED, || None), None);
        // A network drive.
        assert_eq!(method(4, unasked), None);
    }

    #[test]
    fn only_drive_roots_have_a_letter() {
        let letter = |text: &str| drive_letter(Path::new(text));
        assert_eq!(letter(r"e:\"), Some('E'));
        assert_eq!(letter("E:"), Some('E'));
        assert_eq!(letter(r"\\?\E:\"), Some('E'));
        assert_eq!(letter(r"E:\folder"), None);
        assert_eq!(letter(r"\\host\share"), None);
        assert_eq!(letter(""), None);
    }

    /// Nothing here can eject a drive: both calls are refused before any device
    /// is touched.
    #[test]
    fn the_system_drive_and_folders_are_refused() {
        let system = std::env::var("SystemDrive").unwrap() + r"\";
        assert!(!is_ejectable(Path::new(&system)));
        assert!(eject(Path::new(&system)).is_err());
        assert!(eject(&std::env::temp_dir()).is_err());
    }
}
