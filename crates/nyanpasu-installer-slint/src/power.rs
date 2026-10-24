//! Power state for the acrylic backdrop, which blurs live and so costs battery.

use windows::Win32::{
    Foundation::{ERROR_SUCCESS, HANDLE},
    System::{
        Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, GetSystemPowerStatus, HPOWERNOTIFY,
            PowerSettingRegisterNotification, PowerSettingUnregisterNotification,
            SYSTEM_POWER_STATUS,
        },
        SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_POWER_SAVING_STATUS},
    },
    UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK,
};

/// Whether the PC runs on battery or with battery/energy saver on. Windows
/// reports energy saver (24H2+) through the same flag as battery saver.
pub(crate) fn saving() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return false;
    }
    status.ACLineStatus == 0 || status.SystemStatusFlag == 1
}

type Callback = Box<dyn Fn() + Send + Sync>;

/// Calls back on a system thread when the power source or saver state
/// changes, until dropped.
pub(crate) struct Watch(Vec<HPOWERNOTIFY>);

pub(crate) fn watch(on_change: impl Fn() + Send + Sync + 'static) -> Watch {
    // Leaked: Windows does not promise that unregistering waits for a running
    // callback, and the installer watches once per process.
    let callback: &'static Callback = Box::leak(Box::new(Box::new(on_change) as Callback));
    let parameters: &'static DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS =
        Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(notify),
            Context: std::ptr::from_ref(callback).cast_mut().cast(),
        }));
    let mut handles = vec![];
    for setting in [GUID_ACDC_POWER_SOURCE, GUID_POWER_SAVING_STATUS] {
        let mut handle = std::ptr::null_mut();
        let registered = unsafe {
            PowerSettingRegisterNotification(
                &setting,
                DEVICE_NOTIFY_CALLBACK,
                HANDLE(std::ptr::from_ref(parameters).cast_mut().cast()),
                &mut handle,
            )
        };
        if registered == ERROR_SUCCESS {
            handles.push(HPOWERNOTIFY(handle as isize));
        }
    }
    Watch(handles)
}

unsafe extern "system" fn notify(
    context: *const std::ffi::c_void,
    _kind: u32,
    _setting: *const std::ffi::c_void,
) -> u32 {
    (unsafe { &*context.cast::<Callback>() })();
    ERROR_SUCCESS.0
}

impl Drop for Watch {
    fn drop(&mut self) {
        for handle in self.0.drain(..) {
            let _ = unsafe { PowerSettingUnregisterNotification(handle) };
        }
    }
}
