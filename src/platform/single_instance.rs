use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
use windows::core::{PCWSTR, w};

const MUTEX_NAME: PCWSTR = w!("Local\\claunch2Mutex-v01819");
const SHOW_EVENT_NAME: PCWSTR = w!("Local\\claunch2Show-v01819");
const ASFW_ANY: u32 = 0xFFFF_FFFF;

pub struct Instance {
    pub show_event: HANDLE,
    _mutex: HANDLE,
}

/// Returns `Some` for the first instance. Returns `None` for a second instance,
/// after waking the resident one.
pub fn attach_or_signal() -> Option<Instance> {
    unsafe {
        let mutex = match CreateMutexW(None, true, MUTEX_NAME) {
            Ok(handle) => handle,
            Err(err) => {
                super::log::write(&format!("CreateMutexW failed: {err:?}"));
                return None;
            }
        };

        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Give the resident instance permission to take the foreground.
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            match OpenEventW(
                windows::Win32::System::Threading::EVENT_MODIFY_STATE,
                false,
                SHOW_EVENT_NAME,
            ) {
                Ok(event) => {
                    let _ = SetEvent(event);
                    let _ = CloseHandle(event);
                    super::log::write("signaled resident instance");
                }
                Err(err) => {
                    super::log::write(&format!("OpenEventW failed: {err:?}"));
                }
            }
            let _ = CloseHandle(mutex);
            return None;
        }

        let show_event = match CreateEventW(None, false, false, SHOW_EVENT_NAME) {
            Ok(handle) => handle,
            Err(err) => {
                super::log::write(&format!("CreateEventW failed: {err:?}"));
                let _ = CloseHandle(mutex);
                return None;
            }
        };

        Some(Instance {
            show_event,
            _mutex: mutex,
        })
    }
}

pub fn spawn_wait_thread(
    event: HANDLE,
    sender: async_channel::Sender<super::monitor::MonitorEvent>,
) {
    struct SendHandle(HANDLE);
    unsafe impl Send for SendHandle {}
    impl SendHandle {
        fn get(&self) -> HANDLE {
            self.0
        }
    }

    let event = SendHandle(event);
    std::thread::spawn(move || loop {
        let result = unsafe { WaitForSingleObject(event.get(), u32::MAX) };
        if result == WAIT_OBJECT_0 {
            if sender
                .send_blocking(super::monitor::MonitorEvent::Show)
                .is_err()
            {
                break;
            }
        } else {
            super::log::write(&format!("WaitForSingleObject returned {result:?}"));
            break;
        }
    });
}
