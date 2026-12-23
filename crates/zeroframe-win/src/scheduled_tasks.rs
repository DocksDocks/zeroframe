//! Windows Task Scheduler 2.0 adapter via early-bound COM (`ITaskService`, `ITaskFolder`, `IRegisteredTask`).
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsScheduledTasks.cs`.

use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Error as WinError, HRESULT};
use zeroframe_core::platform::{PlatformError, PlatformResult, ScheduledTasks};

const HRESULT_FILE_NOT_FOUND: HRESULT = HRESULT(0x8007_0002_u32 as i32);
const HRESULT_PATH_NOT_FOUND: HRESULT = HRESULT(0x8007_0003_u32 as i32);
const HRESULT_ACCESS_DENIED: HRESULT = HRESULT(0x8007_0005_u32 as i32);

/// RAII COM initializer for the calling thread.
///
/// Must be declared before any COM interface bindings in a scope so Rust drops all COM pointers
/// before [`CoUninitialize`] executes.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> PlatformResult<Self> {
        // SAFETY: Initializes COM on the current thread; RPC_E_CHANGED_MODE means the thread is
        // already initialized in another apartment model and must not be uninitialized by us.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(PlatformError::Other(format!(
                "Couldn't initialize COM for Task Scheduler (0x{:08X}).",
                hr.0 as u32
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches a preceding successful CoInitializeEx call on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Live Windows implementation of [`ScheduledTasks`] backed by Task Scheduler 2.0 COM interfaces.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsScheduledTasks;

impl WindowsScheduledTasks {
    pub fn new() -> Self {
        Self
    }
}

impl ScheduledTasks for WindowsScheduledTasks {
    fn get_enabled(&self, path: &str) -> PlatformResult<Option<bool>> {
        let _com = ComGuard::init()?;
        let service = connect_service()?;
        let Some(task) = find_task(&service, path)? else {
            return Ok(None);
        };
        // SAFETY: `task` is a valid IRegisteredTask COM pointer obtained from ITaskFolder::GetTask.
        let enabled = unsafe { task.Enabled() }
            .map_err(|e| map_com_error(e, &format!("read task {path}")))?;
        Ok(Some(enabled != VARIANT_FALSE))
    }

    fn set_enabled(&self, path: &str, enabled: bool) -> PlatformResult<()> {
        let _com = ComGuard::init()?;
        let service = connect_service()?;
        let task = find_task(&service, path)?
            .ok_or_else(|| PlatformError::NotFound(format!("Task {path} not found.")))?;

        let desired = if enabled { VARIANT_TRUE } else { VARIANT_FALSE };
        // SAFETY: `task` is a valid IRegisteredTask COM pointer; VARIANT_BOOL encodes bool state.
        unsafe { task.SetEnabled(desired) }
            .map_err(|e| map_com_error(e, &format!("update task {path}")))?;
        drop(task);

        // Task Scheduler does not guarantee persistence for every task type, so re-read from SCM/COM.
        let persisted = match find_task(&service, path)? {
            Some(reloaded) => {
                // SAFETY: `reloaded` is a freshly fetched IRegisteredTask COM pointer.
                let current = unsafe { reloaded.Enabled() }
                    .map_err(|e| map_com_error(e, &format!("verify task {path}")))?;
                (current != VARIANT_FALSE) == enabled
            }
            None => false,
        };
        if !persisted {
            return Err(PlatformError::Other(format!(
                "Task {path} didn't keep the new state."
            )));
        }
        Ok(())
    }
}

fn connect_service() -> PlatformResult<ITaskService> {
    // SAFETY: TaskScheduler CLSID is a standard in-process Windows COM server; COM is initialized.
    let service: ITaskService =
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| map_com_error(e, "create Task Scheduler service"))?;
    let empty = VARIANT::default();
    // SAFETY: Passing empty (VT_EMPTY) VARIANTs connects to the local Task Scheduler as current user.
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }
        .map_err(|e| map_com_error(e, "connect to Task Scheduler"))?;
    Ok(service)
}

fn find_task(service: &ITaskService, path: &str) -> PlatformResult<Option<IRegisteredTask>> {
    let (folder_path, name) = split_task_path(path)?;
    let folder_bstr = BSTR::from(folder_path);
    // SAFETY: `service` is a connected ITaskService and `folder_bstr` is a valid BSTR.
    let folder: ITaskFolder = match unsafe { service.GetFolder(&folder_bstr) } {
        Ok(f) => f,
        Err(err) => return map_find_error(err, path),
    };
    let name_bstr = BSTR::from(name);
    // SAFETY: `folder` is a valid ITaskFolder and `name_bstr` is a valid BSTR.
    match unsafe { folder.GetTask(&name_bstr) } {
        Ok(task) => Ok(Some(task)),
        Err(err) => map_find_error(err, path),
    }
}

fn split_task_path(path: &str) -> PlatformResult<(&str, &str)> {
    if !path.starts_with('\\')
        || path.ends_with('\\')
        || path.contains('/')
        || path.contains("\\\\")
        || path.contains('\0')
    {
        return Err(PlatformError::InvalidData(format!(
            "Task path must look like \\Folder\\Name: {path}"
        )));
    }
    if path[1..]
        .split('\\')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(PlatformError::InvalidData(format!(
            "Task path must look like \\Folder\\Name: {path}"
        )));
    }
    let split = path.rfind('\\').expect("path starts with backslash");
    let folder = if split == 0 { r"\" } else { &path[..split] };
    let name = &path[split + 1..];
    Ok((folder, name))
}

fn map_find_error<T>(err: WinError, path: &str) -> PlatformResult<Option<T>> {
    let code = err.code();
    if code == HRESULT_FILE_NOT_FOUND || code == HRESULT_PATH_NOT_FOUND {
        Ok(None)
    } else if code == HRESULT_ACCESS_DENIED {
        Err(PlatformError::PermissionDenied(format!(
            "Access denied reading task {path}."
        )))
    } else {
        Err(PlatformError::Other(format!(
            "Couldn't read task {path}: {err}"
        )))
    }
}

fn map_com_error(err: WinError, action: &str) -> PlatformError {
    if err.code() == HRESULT_ACCESS_DENIED {
        PlatformError::PermissionDenied(format!("Access denied trying to {action}: {err}"))
    } else {
        PlatformError::Other(format!("Couldn't {action}: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_task_path_handles_root_nested_and_invalid() {
        assert_eq!(split_task_path(r"\MyTask").unwrap(), (r"\", "MyTask"));
        assert_eq!(
            split_task_path(
                r"\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser"
            )
            .unwrap(),
            (
                r"\Microsoft\Windows\Application Experience",
                "Microsoft Compatibility Appraiser"
            )
        );
        assert!(split_task_path("NoSlash").is_err());
        assert!(split_task_path(r"Relative\Task").is_err());
        assert!(split_task_path(r"\").is_err());
        assert!(split_task_path(r"\Trailing\").is_err());
        assert!(split_task_path(r"\Forward/Slash").is_err());
        assert!(split_task_path(r"\Double\\Slash").is_err());
        assert!(split_task_path(r"\\UncLike").is_err());
        assert!(split_task_path(r"\.").is_err());
        assert!(split_task_path(r"\..").is_err());
        assert!(split_task_path(r"\Folder\.\Task").is_err());
        assert!(split_task_path(r"\Folder\..\Task").is_err());
        assert!(split_task_path(r"\Folder\.").is_err());
        assert!(split_task_path(r"\Folder\..").is_err());
        assert!(split_task_path("").is_err());
    }

    #[test]
    fn read_only_missing_task_returns_none() {
        let tasks = WindowsScheduledTasks::new();
        assert_eq!(
            tasks
                .get_enabled(r"\ZeroframeNonExistentFolder\ZeroframeNonExistentTask")
                .unwrap(),
            None
        );
        assert_eq!(
            tasks.get_enabled(r"\ZeroframeNonExistentRootTask").unwrap(),
            None
        );
    }
}
