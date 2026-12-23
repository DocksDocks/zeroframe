//! Windows Update Agent (WUA) COM client for driver updates from Windows Update itself.
//!
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsUpdateAgent.cs`.
//! Every COM object is created and used on a single dedicated MTA (`COINIT_MULTITHREADED`)
//! background worker thread shared across the process, gated by a single-flight `busy` flag
//! that remains set if a call times out so a hung search/download is never followed by an install.
//! Refuses `SYSTEM`, targets `ssWindowsUpdate` (2) online with `AllowSourcePrompts = false`, and
//! **NEVER** calls `AcceptEula`, `IsForced`/`SetIsForced`, `Commit`, or `RunWizard`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{DECIMAL, SYSTEMTIME, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::UpdateAgent::{
    IDownloadResult, IInstallationResult, ISystemInformation, IUpdate, IUpdate3, IUpdateCollection,
    IUpdateSession, IWindowsDriverUpdate, SystemInformation, UpdateCollection, UpdateSession,
    orcSucceeded, orcSucceededWithErrors, ssWindowsUpdate, utDriver,
};
use windows::Win32::System::Variant::VariantTimeToSystemTime;
use windows::core::{BSTR, Interface};

use zeroframe_core::model::{DateOnly, Guid};
use zeroframe_core::platform::{
    DriverInstallResult, DriverOffer, PlatformError, PlatformResult, WindowsUpdate,
    WindowsUpdateInfo,
};

use crate::security::is_system;

/// Error message when a driver operation is attempted from `NT AUTHORITY\SYSTEM`.
pub const FROM_SERVICE: &str = WindowsUpdateInfo::FROM_SERVICE;
/// Error message when the single-flight WUA worker is already busy (including after a timeout).
pub const STILL_BUSY: &str =
    "Windows Update is still busy with Zeroframe's last request. Close Zeroframe and try again.";
pub const RESTART_FIRST: &str = "Restart Windows first: an earlier update is waiting for it.";
pub const INSTALLING_ELSE: &str =
    "Windows Update is installing something else. Run setup again once it's done.";
pub const NO_LONGER_OFFERED: &str = "Windows Update no longer offers that driver. Run setup again.";
pub const ASKS_FOR_LICENCE: &str = "Windows Update asks for a licence to be accepted for that driver, which Zeroframe never does for you.";

const CLIENT_APPLICATION: &str = "Zeroframe";

// OR joins only whole groups, and Microsoft doesn't document which group optional drivers are in,
// so both BrowseOnly=1 and BrowseOnly=0 are queried.
const CRITERIA: &str = "(IsInstalled=0 and IsHidden=0 and Type='Driver' and BrowseOnly=1) or (IsInstalled=0 and IsHidden=0 and Type='Driver' and BrowseOnly=0)";

const SEARCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const SEARCH_KEPT: Duration = Duration::from_secs(10 * 60);

/// Refuses driver installation/download/removal operations when running as `NT AUTHORITY\SYSTEM`.
pub(crate) fn refuse_system() -> PlatformResult<()> {
    if is_system() {
        Err(PlatformError::other(FROM_SERVICE))
    } else {
        Ok(())
    }
}

type WorkFn = Box<dyn FnOnce(&mut WorkerState) + Send + 'static>;

struct WorkerGate {
    busy: bool,
    sender: Option<mpsc::Sender<WorkFn>>,
}

struct AgentCore {
    gate: Mutex<WorkerGate>,
}

/// COM state created and touched exclusively on the dedicated MTA worker thread.
struct WorkerState {
    com_init_error: Option<i32>,
    session: Option<IUpdateSession>,
    updates: HashMap<(Guid, i32), IUpdate>,
    offers: Option<Vec<DriverOffer>>,
    searched_at: Option<Instant>,
}

impl WorkerState {
    fn new(com_init_error: Option<i32>) -> Self {
        Self {
            com_init_error,
            session: None,
            updates: HashMap::new(),
            offers: None,
            searched_at: None,
        }
    }

    fn clear_cache(&mut self) {
        self.updates.clear();
        self.offers = None;
        self.searched_at = None;
    }

    fn ensure_com(&self, action: &str) -> PlatformResult<()> {
        if let Some(hr) = self.com_init_error {
            return Err(WindowsUpdateInfo::describe(hr, action));
        }
        Ok(())
    }

    fn session(&mut self) -> windows_core::Result<IUpdateSession> {
        if let Some(ref existing) = self.session {
            return Ok(existing.clone());
        }
        // SAFETY: Called on our dedicated MTA-initialized worker thread.
        let session: IUpdateSession =
            unsafe { CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER) }?;
        let app_id = BSTR::from(CLIENT_APPLICATION);
        // SAFETY: `session` is a live `IUpdateSession` COM interface.
        unsafe { session.SetClientApplicationID(&app_id) }?;
        self.session = Some(session.clone());
        Ok(session)
    }

    fn search(&mut self, criteria: &str) -> PlatformResult<Vec<IUpdate>> {
        let session = self
            .session()
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;
        // SAFETY: Called on our MTA worker thread on a live `IUpdateSession`.
        let searcher = unsafe { session.CreateUpdateSearcher() }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;

        let app_id = BSTR::from(CLIENT_APPLICATION);
        // SAFETY: `searcher` is a live `IUpdateSearcher`. Targets Windows Update online only.
        unsafe { searcher.SetClientApplicationID(&app_id) }
            .and_then(|()| {
                // SAFETY: `searcher` is a live `IUpdateSearcher`.
                unsafe { searcher.SetServerSelection(ssWindowsUpdate) }
            })
            .and_then(|()| {
                // SAFETY: `searcher` is a live `IUpdateSearcher`.
                unsafe { searcher.SetOnline(VARIANT_TRUE) }
            })
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;

        let criteria_bstr = BSTR::from(criteria);
        // SAFETY: `searcher` is configured and `criteria_bstr` is a valid BSTR.
        let result = unsafe { searcher.Search(&criteria_bstr) }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;

        // SAFETY: `result` is a valid `ISearchResult`.
        let code = unsafe { result.ResultCode() }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;
        if code != orcSucceeded {
            return Err(PlatformError::other(format!(
                "Windows Update's search for drivers ended with result {}.",
                code.0
            )));
        }

        // SAFETY: `result` is a valid `ISearchResult` returning its `IUpdateCollection`.
        let found = unsafe { result.Updates() }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;
        // SAFETY: `found` is a valid `IUpdateCollection`.
        let count = unsafe { found.Count() }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;

        let mut updates = Vec::with_capacity(count.max(0) as usize);
        for i in 0..count {
            // SAFETY: `0 <= i < count` on `found`.
            let item = unsafe { found.get_Item(i) }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;
            updates.push(item);
        }
        Ok(updates)
    }

    fn find(&mut self, key: (Guid, i32), action: &str) -> PlatformResult<IUpdate> {
        if let Some(existing) = self.updates.get(&key) {
            return Ok(existing.clone());
        }
        let criteria = format!("UpdateID='{}' and RevisionNumber={}", key.0, key.1);
        let found = self.search(&criteria)?;
        if found.len() != 1 {
            return Err(PlatformError::windows_update_unavailable(
                NO_LONGER_OFFERED,
                0,
            ));
        }
        let update = found.into_iter().next().unwrap();
        // SAFETY: `update` is a live `IUpdate` COM object.
        let update_type = unsafe { update.Type() }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, action))?;
        if update_type != utDriver {
            return Err(PlatformError::windows_update_unavailable(
                NO_LONGER_OFFERED,
                0,
            ));
        }
        self.updates.insert(key, update.clone());
        Ok(update)
    }
}

struct InvalidateCacheOnDrop<'a>(&'a mut WorkerState);

impl Drop for InvalidateCacheOnDrop<'_> {
    fn drop(&mut self) {
        self.0.clear_cache();
    }
}

impl AgentCore {
    fn new() -> Self {
        Self {
            gate: Mutex::new(WorkerGate {
                busy: false,
                sender: None,
            }),
        }
    }

    fn run<T, F>(
        &self,
        action: &'static str,
        timeout: Option<Duration>,
        call: F,
    ) -> PlatformResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut WorkerState) -> PlatformResult<T> + Send + 'static,
    {
        refuse_system()?;

        let (reply_tx, reply_rx) = mpsc::sync_channel::<PlatformResult<T>>(1);
        let tx = {
            let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            if gate.busy {
                return Err(PlatformError::windows_update_unavailable(STILL_BUSY, 0));
            }
            gate.busy = true;
            if gate.sender.is_none() {
                let (work_tx, work_rx) = mpsc::channel::<WorkFn>();
                thread::Builder::new()
                    .name("Zeroframe Windows Update".to_string())
                    .spawn(move || {
                        // SAFETY: Dedicated background worker thread initializes COM in MTA once
                        // and lives for the lifetime of the process (as COM objects left mid-call need).
                        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                        let init_err = if hr.is_ok() { None } else { Some(hr.0) };
                        let mut state = WorkerState::new(init_err);
                        while let Ok(work) = work_rx.recv() {
                            work(&mut state);
                        }
                    })
                    .map_err(|e| {
                        gate.busy = false;
                        PlatformError::other(format!(
                            "Couldn't start Windows Update worker thread: {e}"
                        ))
                    })?;
                gate.sender = Some(work_tx);
            }
            gate.sender.clone().unwrap()
        };

        let work: WorkFn = Box::new(move |state: &mut WorkerState| {
            let result = match state.ensure_com(action) {
                Ok(()) => call(state),
                Err(err) => Err(err),
            };
            // Clear `busy` BEFORE waking the caller so an immediate subsequent call never sees
            // the agent still busy.
            {
                let mut gate = shared_core().gate.lock().unwrap_or_else(|e| e.into_inner());
                gate.busy = false;
            }
            let _ = reply_tx.send(result);
        });

        if tx.send(work).is_err() {
            let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            gate.busy = false;
            return Err(PlatformError::windows_update_unavailable(
                "Windows Update worker thread stopped unexpectedly.",
                0,
            ));
        }

        match timeout {
            Some(limit) => match reply_rx.recv_timeout(limit) {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Check once in case the worker completed right as the timeout elapsed.
                    if let Ok(result) = reply_rx.try_recv() {
                        return result;
                    }
                    // Leave `busy == true` until the hung COM call finishes!
                    let mins = limit.as_secs() / 60;
                    Err(PlatformError::windows_update_unavailable(
                        format!(
                            "Windows Update didn't answer in {mins} minutes; nothing was changed. Try again later."
                        ),
                        0,
                    ))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err(PlatformError::windows_update_unavailable(
                        "Windows Update worker disconnected unexpectedly.",
                        0,
                    ))
                }
            },
            None => reply_rx.recv().map_err(|_| {
                PlatformError::windows_update_unavailable(
                    "Windows Update worker disconnected unexpectedly.",
                    0,
                )
            })?,
        }
    }
}

static SHARED_CORE: OnceLock<AgentCore> = OnceLock::new();

fn shared_core() -> &'static AgentCore {
    SHARED_CORE.get_or_init(AgentCore::new)
}

/// Process-wide singleton handle to the Windows Update Agent COM worker.
///
/// Constructing `WindowsUpdateAgent` is cheap and starts no thread until the first WUA call;
/// all instances share the single MTA worker and single-flight `busy` gate.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsUpdateAgent;

impl WindowsUpdateAgent {
    pub const fn new() -> Self {
        Self
    }

    /// Returns the shared process-wide Windows Update agent handle.
    pub fn shared() -> &'static Self {
        static INSTANCE: WindowsUpdateAgent = WindowsUpdateAgent;
        &INSTANCE
    }
}

impl WindowsUpdate for WindowsUpdateAgent {
    fn runs_as_system(&self) -> bool {
        is_system()
    }

    fn cant_install_now(&self) -> PlatformResult<Option<String>> {
        shared_core().run(
            "check whether it can install",
            Some(SEARCH_TIMEOUT),
            |state| {
                // SAFETY: Called on our MTA worker thread.
                let system: ISystemInformation =
                    unsafe { CoCreateInstance(&SystemInformation, None, CLSCTX_INPROC_SERVER) }
                        .map_err(|e| {
                            WindowsUpdateInfo::describe(e.code().0, "check whether it can install")
                        })?;
                let session = state.session().map_err(|e| {
                    WindowsUpdateInfo::describe(e.code().0, "check whether it can install")
                })?;
                // SAFETY: `session` is a valid `IUpdateSession`.
                let installer = unsafe { session.CreateUpdateInstaller() }.map_err(|e| {
                    WindowsUpdateInfo::describe(e.code().0, "check whether it can install")
                })?;

                // SAFETY: Valid COM interface pointers on the MTA worker thread.
                let sys_reboot = unsafe { system.RebootRequired() }.map_err(|e| {
                    WindowsUpdateInfo::describe(e.code().0, "check whether it can install")
                })?;
                // SAFETY: Valid `IUpdateInstaller`.
                let inst_reboot =
                    unsafe { installer.RebootRequiredBeforeInstallation() }.map_err(|e| {
                        WindowsUpdateInfo::describe(e.code().0, "check whether it can install")
                    })?;
                if sys_reboot.as_bool() || inst_reboot.as_bool() {
                    return Ok(Some(RESTART_FIRST.to_string()));
                }

                // SAFETY: Valid `IUpdateInstaller`.
                let busy = unsafe { installer.IsBusy() }.map_err(|e| {
                    WindowsUpdateInfo::describe(e.code().0, "check whether it can install")
                })?;
                if busy.as_bool() {
                    Ok(Some(INSTALLING_ELSE.to_string()))
                } else {
                    Ok(None)
                }
            },
        )
    }

    fn search_drivers(&self) -> PlatformResult<Vec<DriverOffer>> {
        shared_core().run("search for drivers", Some(SEARCH_TIMEOUT), |state| {
            if let (Some(kept), Some(at)) = (&state.offers, state.searched_at)
                && at.elapsed() < SEARCH_KEPT
            {
                return Ok(kept.clone());
            }

            let found = state.search(CRITERIA)?;
            let mut updates = HashMap::with_capacity(found.len());
            let mut offers = Vec::with_capacity(found.len());
            for update in found {
                let offer = build_offer(&update)?;
                let key = parse_key(&offer.update_id, offer.revision)?;
                updates.insert(key, update);
                offers.push(offer);
            }
            state.updates = updates;
            state.offers = Some(offers.clone());
            state.searched_at = Some(Instant::now());
            Ok(offers)
        })
    }

    fn download(&self, update_id: &str, revision: i32) -> PlatformResult<()> {
        let key = parse_key(update_id, revision)?;
        shared_core().run("download it", Some(DOWNLOAD_TIMEOUT), move |state| {
            let update = state.find(key, "download it")?;
            let session = state
                .session()
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "download it"))?;
            // SAFETY: `session` is a live `IUpdateSession` on our MTA thread.
            let downloader = unsafe { session.CreateUpdateDownloader() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "download it"))?;

            let app_id = BSTR::from(CLIENT_APPLICATION);
            let coll = one_collection(&update, "download it")?;
            // SAFETY: `downloader` is live; sets ClientApplicationID and the single-update collection.
            unsafe { downloader.SetClientApplicationID(&app_id) }
                .and_then(|()| {
                    // SAFETY: `downloader` is live and `coll` holds the single update.
                    unsafe { downloader.SetUpdates(&coll) }
                })
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "download it"))?;

            // SAFETY: Performs the WUA download for the single requested update.
            let result = unsafe { downloader.Download() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "download it"))?;
            // SAFETY: Reads download result code and downloaded status.
            let code = unsafe { result.ResultCode() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "download it"))?;
            // SAFETY: `update` is a live `IUpdate`.
            let is_downloaded = unsafe { update.IsDownloaded() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "download it"))?;

            if code != orcSucceeded || !is_downloaded.as_bool() {
                let hr = download_error_code(&result);
                return Err(WindowsUpdateInfo::describe(hr, "download it"));
            }
            Ok(())
        })
    }

    fn install(&self, update_id: &str, revision: i32) -> PlatformResult<DriverInstallResult> {
        let key = parse_key(update_id, revision)?;
        // Locate first under the search timeout; the actual installation has no timeout.
        shared_core().run("find it", Some(SEARCH_TIMEOUT), move |state| {
            let _ = state.find(key, "find it")?;
            Ok(())
        })?;

        shared_core().run("install it", None, move |state| {
            // Always invalidate cached search results when installation finishes or fails.
            let guard = InvalidateCacheOnDrop(state);
            let update =
                guard.0.updates.get(&key).cloned().ok_or_else(|| {
                    PlatformError::windows_update_unavailable(NO_LONGER_OFFERED, 0)
                })?;

            // SAFETY: `update` is a live `IUpdate`. Never accept EULAs on the user's behalf!
            let eula_accepted = unsafe { update.EulaAccepted() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;
            if !eula_accepted.as_bool() {
                return Err(PlatformError::windows_update_unavailable(
                    ASKS_FOR_LICENCE,
                    0,
                ));
            }

            let session = guard
                .0
                .session()
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;
            // SAFETY: `session` is a live `IUpdateSession` on our MTA thread.
            let installer = unsafe { session.CreateUpdateInstaller() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;

            let app_id = BSTR::from(CLIENT_APPLICATION);
            let coll = one_collection(&update, "install it")?;
            // SAFETY: Configures `ClientApplicationID`, disables source prompts, and sets the
            // single-item collection. NEVER sets `IsForced`, NEVER calls `AcceptEula`/`Commit`/`RunWizard`.
            unsafe { installer.SetClientApplicationID(&app_id) }
                .and_then(|()| {
                    // SAFETY: Disables interactive source prompts on `installer`.
                    unsafe { installer.SetAllowSourcePrompts(VARIANT_FALSE) }
                })
                .and_then(|()| {
                    // SAFETY: Assigns the single-update collection to `installer`.
                    unsafe { installer.SetUpdates(&coll) }
                })
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;

            // SAFETY: Installs exactly the single update in `coll`.
            let result = unsafe { installer.Install() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;

            // SAFETY: Reads overall and per-update installation results.
            let code = unsafe { result.ResultCode() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;
            // SAFETY: Index 0 corresponds to the single update in `coll`.
            let own = unsafe { result.GetUpdateResult(0) }
                .and_then(|r| {
                    // SAFETY: `r` is a live `IUpdateInstallationResult`.
                    unsafe { r.ResultCode() }
                })
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;
            let hr = install_error_code(&result);
            // SAFETY: Reads reboot requirement flag from `IInstallationResult`.
            let restart = unsafe { result.RebootRequired() }
                .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "install it"))?;

            let succeeded =
                code == orcSucceeded || (code == orcSucceededWithErrors && own == orcSucceeded);
            Ok(DriverInstallResult {
                succeeded,
                result_code: own.0,
                hresult: hr,
                reboot_required: restart.as_bool(),
            })
        })
    }
}

// ---------------------------------------------------------------------------
// COM conversion & identity helpers
// ---------------------------------------------------------------------------

fn parse_key(update_id: &str, revision: i32) -> PlatformResult<(Guid, i32)> {
    let id = Guid::parse(update_id).map_err(|_| {
        PlatformError::invalid_data(format!(
            "\"{update_id}\" revision {revision} isn't a Windows Update identity."
        ))
    })?;
    if revision < 0 {
        return Err(PlatformError::invalid_data(format!(
            "\"{update_id}\" revision {revision} isn't a Windows Update identity."
        )));
    }
    Ok((id, revision))
}

fn one_collection(update: &IUpdate, action: &str) -> PlatformResult<IUpdateCollection> {
    // SAFETY: Called on our MTA worker thread.
    let coll: IUpdateCollection =
        unsafe { CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| WindowsUpdateInfo::describe(e.code().0, action))?;
    // SAFETY: Adds `update` to the newly created `IUpdateCollection`.
    unsafe { coll.Add(update) }.map_err(|e| WindowsUpdateInfo::describe(e.code().0, action))?;
    Ok(coll)
}

fn build_offer(update: &IUpdate) -> PlatformResult<DriverOffer> {
    // SAFETY: `update` is a live `IUpdate` COM pointer on our MTA worker thread.
    let identity = unsafe { update.Identity() }
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;
    // SAFETY: `identity` is a valid `IUpdateIdentity`.
    let update_id = unsafe { identity.UpdateID() }
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?
        .to_string();
    // SAFETY: `identity` is a valid `IUpdateIdentity`.
    let revision = unsafe { identity.RevisionNumber() }
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?;
    // SAFETY: `update` is a valid `IUpdate`.
    let title = unsafe { update.Title() }
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?
        .to_string();

    let driver_iface = update.cast::<IWindowsDriverUpdate>().ok();
    let (hardware_id, driver_class, provider, date) = if let Some(drv) = driver_iface {
        // SAFETY: `drv` is a valid `IWindowsDriverUpdate` interface obtained via `QueryInterface`.
        let hw = unsafe { drv.DriverHardwareID() }
            .ok()
            .and_then(non_empty_bstr);
        // SAFETY: Valid `IWindowsDriverUpdate`.
        let cls = unsafe { drv.DriverClass() }.ok().and_then(non_empty_bstr);
        // SAFETY: Valid `IWindowsDriverUpdate`.
        let prov = unsafe { drv.DriverProvider() }
            .ok()
            .and_then(non_empty_bstr);
        // SAFETY: Valid `IWindowsDriverUpdate`.
        let dt = unsafe { drv.DriverVerDate() }
            .ok()
            .and_then(ole_date_to_date_only);
        (hw, cls, prov, dt)
    } else {
        (None, None, None, None)
    };

    let browse_only = update
        .cast::<IUpdate3>()
        .ok()
        .and_then(|u3| {
            // SAFETY: `u3` is a valid `IUpdate3` obtained via `QueryInterface`.
            unsafe { u3.BrowseOnly() }.ok()
        })
        .is_some_and(|b| b.as_bool());

    // SAFETY: Valid `IUpdate`.
    let eula_accepted = unsafe { update.EulaAccepted() }
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?
        .as_bool();
    // SAFETY: Valid `IUpdate`.
    let needs_input = unsafe { update.InstallationBehavior() }
        .and_then(|b| {
            // SAFETY: `b` is a live `IInstallationBehavior`.
            unsafe { b.CanRequestUserInput() }
        })
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?
        .as_bool();
    // SAFETY: Valid `IUpdate`.
    let bundled = unsafe { update.BundledUpdates() }
        .and_then(|c| {
            // SAFETY: `c` is a live `IUpdateCollection`.
            unsafe { c.Count() }
        })
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?
        > 0;
    // SAFETY: Valid `IUpdate`.
    let downloaded = unsafe { update.IsDownloaded() }
        .map_err(|e| WindowsUpdateInfo::describe(e.code().0, "search for drivers"))?
        .as_bool();
    // SAFETY: Valid `IUpdate`.
    let max_download_bytes = unsafe { update.MaxDownloadSize() }
        .ok()
        .and_then(decimal_to_u64);

    Ok(DriverOffer {
        update_id,
        revision,
        title,
        hardware_id,
        driver_class,
        provider,
        date,
        browse_only,
        eula_accepted,
        needs_input,
        bundled,
        downloaded,
        max_download_bytes,
    })
}

fn non_empty_bstr(b: BSTR) -> Option<String> {
    let s = b.to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn ole_date_to_date_only(vtime: f64) -> Option<DateOnly> {
    if !vtime.is_finite() {
        return None;
    }
    let mut st = SYSTEMTIME::default();
    // SAFETY: `st` is a valid writable `SYSTEMTIME` struct. Returns non-zero on success.
    let ok = unsafe { VariantTimeToSystemTime(vtime, &mut st) };
    if ok == 0 {
        return None;
    }
    DateOnly::new(st.wYear as i32, st.wMonth as u8, st.wDay as u8)
}

fn decimal_to_u64(dec: DECIMAL) -> Option<u64> {
    // SAFETY: `Anonymous1.Anonymous` and `Anonymous2.Lo64` are plain-old-data union fields of COM `DECIMAL`.
    let (scale, sign, lo64) = unsafe {
        (
            dec.Anonymous1.Anonymous.scale,
            dec.Anonymous1.Anonymous.sign,
            dec.Anonymous2.Lo64,
        )
    };
    if sign != 0 || scale > 28 {
        return None;
    }
    let raw = ((dec.Hi32 as u128) << 64) | (lo64 as u128);
    let divisor = 10u128.checked_pow(scale as u32)?;
    u64::try_from(raw / divisor).ok()
}

fn download_error_code(result: &IDownloadResult) -> i32 {
    // SAFETY: Index 0 is the single update added to `IUpdateDownloader`.
    let own = unsafe { result.GetUpdateResult(0) }
        .and_then(|r| {
            // SAFETY: `r` is a live `IUpdateDownloadResult`.
            unsafe { r.HResult() }
        })
        .unwrap_or(0);
    if own != 0 {
        return own;
    }
    // SAFETY: `result` is a valid `IDownloadResult`.
    unsafe { result.HResult() }.unwrap_or(0)
}

fn install_error_code(result: &IInstallationResult) -> i32 {
    // SAFETY: Index 0 is the single update added to `IUpdateInstaller`.
    let own = unsafe { result.GetUpdateResult(0) }
        .and_then(|r| {
            // SAFETY: `r` is a live `IUpdateInstallationResult`.
            unsafe { r.HResult() }
        })
        .unwrap_or(0);
    if own != 0 {
        return own;
    }
    // SAFETY: `result` is a valid `IInstallationResult`.
    unsafe { result.HResult() }.unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{DECIMAL_0, DECIMAL_0_0, DECIMAL_1};

    #[test]
    fn parse_key_validates_guid_and_non_negative_revision() {
        let (g, rev) = parse_key("1d96362b-41fb-4e1e-b903-1858d88fd26e", 200).unwrap();
        assert_eq!(g.to_string(), "1d96362b-41fb-4e1e-b903-1858d88fd26e");
        assert_eq!(rev, 200);

        assert!(parse_key("not-a-guid", 1).is_err());
        assert!(parse_key("1d96362b-41fb-4e1e-b903-1858d88fd26e", -1).is_err());
        assert!(parse_key("' or 1=1 --", 0).is_err());
    }

    #[test]
    fn ole_date_and_decimal_conversions_work() {
        // OLE Automation DATE 0.0 is 1899-12-30; 45658.0 is 2025-01-01.
        assert_eq!(ole_date_to_date_only(45_658.0), DateOnly::new(2025, 1, 1));
        assert_eq!(ole_date_to_date_only(f64::NAN), None);

        let dec = DECIMAL {
            wReserved: 0,
            Anonymous1: DECIMAL_0 {
                Anonymous: DECIMAL_0_0 { scale: 2, sign: 0 },
            },
            Hi32: 0,
            Anonymous2: DECIMAL_1 { Lo64: 34_696_100 },
        };
        assert_eq!(decimal_to_u64(dec), Some(346_961));

        let neg = DECIMAL {
            wReserved: 0,
            Anonymous1: DECIMAL_0 {
                Anonymous: DECIMAL_0_0 {
                    scale: 0,
                    sign: 0x80,
                },
            },
            Hi32: 0,
            Anonymous2: DECIMAL_1 { Lo64: 10 },
        };
        assert_eq!(decimal_to_u64(neg), None);
    }

    #[test]
    fn single_flight_agent_reports_non_system_in_dev() {
        let agent = WindowsUpdateAgent::shared();
        assert_eq!(agent.runs_as_system(), is_system());
    }
}
