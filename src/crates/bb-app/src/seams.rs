//! Every seam the harness must fake, chosen once at construction. Where the C# view models awaited
//! `IProcessLauncher`, `IElevationLauncher`, `IUserConfirm`, `IUserNotice`, `IConflictPrompt`,
//! `IMftIndexService` or `ISystemAppearance`, the app calls one of these. The harness set refuses to
//! launch anything, declines elevation, records every prompt and answers from a script.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bb_core::cancel::CancelToken;
use bb_core::changes::ChangeLogPolicy;
use bb_core::delete::{DeleteOutcome, DeleteProgress, DeleteUndoResult};
use bb_core::mft::{
    IndexListener, IndexListeners, IndexStartMode, IndexerPresence, IndexerUsage, MftIndex,
    NullMftIndex, ProcessUsageSample,
};
use bb_core::newitem::NewItemOutcome;
use bb_core::rename::RenameOutcome;
use bb_core::transfer::{
    ConflictDefaults, ConflictResolution, Resolutions, TransferOutcome, TransferPlan,
    TransferProgress, TransferUndoResult,
};
use bb_elevation::{
    DeleteRetry, ElevatedOperationRunner, ElevatedRun, NewItemRetry, RenameRetry, TransferRetry,
};
use bb_integration::launch::ExecutablePath;
use bb_paths::PathKey;
pub use bb_shell::LaunchRequest;
use bb_theming::SystemAppearance;

use crate::events::EventHub;
use crate::ops::ui::Questions;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The one place a process is started on the user's behalf. `Err` carries the words for the status
/// line.
pub trait ProcessLauncher: Send + Sync {
    fn launch(&self, path: &str, elevated: bool) -> Result<(), String>;

    /// As `launch`, with arguments and a working directory (an editor on a file, a user's command).
    fn start(&self, request: &LaunchRequest) -> Result<(), String> {
        self.launch(&request.file, request.elevated)
    }

    /// The absolute path `program` resolves to against `PATH`, or None. Callers with a fallback
    /// chain ("Windows Terminal, else PowerShell") ask this first.
    fn resolve(&self, program: &str) -> Option<String> {
        ExecutablePath::resolve_on_disk(program)
    }

    /// Whether Windows could run this file as administrator, when this launcher knows; None leaves
    /// the decision to the well-known list.
    fn can_run_elevated(&self, _path: &str) -> Option<bool> {
        None
    }

    /// The exe of another per-user app packed as pack_id, or None when it is not installed.
    /// An implementation that looks at the disk remembers for a few seconds.
    fn installed_app(&self, _pack_id: &str, _exe: &str) -> Option<String> {
        None
    }
}

/// Answering another program that asked the user to choose a file here (`--pick`): the pipe that
/// program made, opened as its client. A hazard seam like the launcher: it reaches another process.
pub trait ReplyChannels: Send + Sync {
    /// Connects to the asker's pipe by its bare name. `Err` carries words for the status line.
    fn connect(&self, pipe_name: &str) -> Result<Box<dyn ReplyChannel>, String>;
}

/// One asker, waiting. Dropping it hangs up, which the asker reads as "nothing was chosen".
pub trait ReplyChannel: Send {
    /// The answer: one path.
    fn send_line(&mut self, text: &str) -> Result<(), String>;
    /// Whether the asker has stopped waiting. False when that cannot be told.
    fn is_closed(&self) -> bool;
}

/// The real channels: named pipes, through `bb-shell`.
pub struct SystemReplyChannels;

impl ReplyChannels for SystemReplyChannels {
    fn connect(&self, pipe_name: &str) -> Result<Box<dyn ReplyChannel>, String> {
        bb_shell::reply_pipe::ReplyPipe::connect(pipe_name)
            .map(|pipe| Box::new(SystemReplyChannel(pipe)) as Box<dyn ReplyChannel>)
            .map_err(|e| format!("The program that asked for a file is not waiting for one: {e}"))
    }
}

struct SystemReplyChannel(bb_shell::reply_pipe::ReplyPipe);

impl ReplyChannel for SystemReplyChannel {
    fn send_line(&mut self, text: &str) -> Result<(), String> {
        self.0.send_line(text).map_err(|e| e.to_string())
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// What became of one pick the harness took: still open, answered with a path, or hung up on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PosedReply {
    Waiting,
    Answered(String),
    Cancelled,
}

/// The harness's end of a pick: it records what the asker would have received.
struct RecordedReply {
    log: Arc<Mutex<Vec<(String, PosedReply)>>>,
    index: usize,
    gone: Arc<Mutex<bool>>,
}

impl ReplyChannel for RecordedReply {
    fn send_line(&mut self, text: &str) -> Result<(), String> {
        lock(&self.log)[self.index].1 = PosedReply::Answered(text.to_string());
        Ok(())
    }

    fn is_closed(&self) -> bool {
        *lock(&self.gone)
    }
}

impl Drop for RecordedReply {
    fn drop(&mut self) {
        let mut log = lock(&self.log);
        if log[self.index].1 == PosedReply::Waiting {
            log[self.index].1 = PosedReply::Cancelled;
        }
    }
}

/// The real launcher: `ShellExecuteExW`, through the one launcher in `bb-shell`.
pub struct SystemProcessLauncher(bb_shell::SystemLauncher);

impl SystemProcessLauncher {
    pub fn new() -> SystemProcessLauncher {
        SystemProcessLauncher(bb_shell::SystemLauncher::new())
    }
}

impl Default for SystemProcessLauncher {
    fn default() -> Self {
        SystemProcessLauncher::new()
    }
}

impl ProcessLauncher for SystemProcessLauncher {
    fn launch(&self, path: &str, elevated: bool) -> Result<(), String> {
        self.0.start(&LaunchRequest {
            file: path.to_string(),
            elevated,
            ..LaunchRequest::default()
        })
    }

    fn start(&self, request: &LaunchRequest) -> Result<(), String> {
        self.0.start(request)
    }

    fn resolve(&self, program: &str) -> Option<String> {
        self.0.resolve(program)
    }

    fn can_run_elevated(&self, path: &str) -> Option<bool> {
        Some(self.0.can_run_elevated(path))
    }

    fn installed_app(&self, pack_id: &str, exe: &str) -> Option<String> {
        self.0.installed_app(pack_id, exe)
    }
}

/// Runs an offered retry with an administrator token. The harness's runner never has one.
pub type ElevatedRunner = Arc<dyn ElevatedOperationRunner + Send + Sync>;

/// What the harness and the tests get: nothing is ever run. It says it *could* elevate, so that the
/// offer is still made and recorded; the harness's prompt is what declines it.
pub struct NoElevation;

fn none<T>() -> ElevatedRun<T> {
    ElevatedRun::unavailable("elevation is not available in this run")
}

impl ElevatedOperationRunner for NoElevation {
    fn can_elevate(&self) -> bool {
        true
    }

    fn run_transfer(
        &self,
        _: &TransferRetry,
        _: Option<&mut dyn FnMut(TransferProgress)>,
        _: &CancelToken,
    ) -> ElevatedRun<TransferOutcome> {
        none()
    }

    fn run_delete(
        &self,
        _: &DeleteRetry,
        _: Option<&mut dyn FnMut(DeleteProgress)>,
        _: &CancelToken,
    ) -> ElevatedRun<DeleteOutcome> {
        none()
    }

    fn run_rename(&self, _: &RenameRetry, _: &CancelToken) -> ElevatedRun<RenameOutcome> {
        none()
    }

    fn run_new_item(&self, _: &NewItemRetry, _: &CancelToken) -> ElevatedRun<NewItemOutcome> {
        none()
    }

    fn undo_transfer(
        &self,
        _: &TransferOutcome,
        _: &CancelToken,
    ) -> ElevatedRun<TransferUndoResult> {
        none()
    }

    fn undo_delete(&self, _: &DeleteOutcome, _: &CancelToken) -> ElevatedRun<DeleteUndoResult> {
        none()
    }
}

/// Offered when an operation was refused for permissions. `true` means "retry it elevated".
pub trait ElevationLauncher: Send + Sync {
    fn offer(&self, what: &str) -> bool;
}

/// The index helper's sign-in task. The product reads the scheduler and changes it through the elevated
/// helper; the harness answers "off" and changes nothing, so no run can install a task.
pub trait SignInTask: Send + Sync {
    fn state(&self) -> bb_core::mft::AutoStartState;
    fn can_choose(&self) -> bool;
    /// Blocks; true when the scheduler now says what was asked.
    fn set(&self, on: bool) -> bool;
}

struct NoSignInTask;

impl SignInTask for NoSignInTask {
    fn state(&self) -> bb_core::mft::AutoStartState {
        bb_core::mft::AutoStartState::Off
    }
    fn can_choose(&self) -> bool {
        false
    }
    fn set(&self, _: bool) -> bool {
        false
    }
}

struct SystemSignInTask(bb_shell::indexing::IndexAutoStart);

impl SignInTask for SystemSignInTask {
    fn state(&self) -> bb_core::mft::AutoStartState {
        self.0.state()
    }
    fn can_choose(&self) -> bool {
        self.0.can_elevate()
    }
    fn set(&self, on: bool) -> bool {
        self.0.set(on)
    }
}

/// The new-file types Windows offers (its ShellNew registration). The product walks the registry; the
/// harness answers a fixed list, so a script does not photograph whatever the machine has installed.
/// Spec: IShellNewCatalog.
pub trait ShellNewCatalog: Send + Sync {
    /// Blocks: the real one walks all of `HKEY_CLASSES_ROOT`.
    fn read(&self) -> Vec<bb_core::newitem::NewFileTemplate>;
}

/// The list a scripted run imports.
struct CannedShellNew;

impl ShellNewCatalog for CannedShellNew {
    fn read(&self) -> Vec<bb_core::newitem::NewFileTemplate> {
        use bb_core::newitem::NewFileTemplate;
        vec![
            NewFileTemplate::new("Text Document", ".txt"),
            NewFileTemplate::new("Rich Text Document", ".rtf"),
            NewFileTemplate::new("Bitmap image", ".bmp"),
        ]
    }
}

struct SystemShellNew(std::path::PathBuf);

impl ShellNewCatalog for SystemShellNew {
    fn read(&self) -> Vec<bb_core::newitem::NewFileTemplate> {
        bb_shell::shell_new::read_templates(&self.0)
    }
}

/// The pnp id of the harness's one phone.
pub const CANNED_PHONE_PNP_ID: &str =
    "\\\\?\\usb#vid_18d1&pid_4ee1#canned#{6ac27878-a6fa-4155-ba85-f98f491d4f33}";

/// One phone held in memory, so a scripted run browses a device without looking at whatever is
/// plugged in: a camera roll of small generated JPEGs with thumbnails, and a Download folder.
pub fn canned_devices() -> Arc<bb_devices::fake::FakeDevices> {
    let devices = Arc::new(bb_devices::fake::FakeDevices::new());
    let phone = devices.add("Pixel 8", CANNED_PHONE_PNP_ID);
    let taken = bb_core::FileTime::from_ymd_hms(2026, 11, 14, 18, 30, 12);
    for (i, colour) in [[0xd0, 0x60, 0x40], [0x40, 0x90, 0xd0], [0x50, 0xb0, 0x60]]
        .iter()
        .enumerate()
    {
        let jpeg = crate::browse::devices::solid_bmp(64, 48, *colour);
        let id = phone.put(
            &format!("Internal shared storage/DCIM/Camera/PXL_2026111{i}_183012345.jpg"),
            &jpeg,
            taken,
        );
        phone.set_thumbnail(&id, &jpeg);
    }
    phone.put(
        "Internal shared storage/Download/notes.txt",
        b"Copied off the phone.\r\n",
        taken,
    );
    phone.mkdirs("Internal shared storage/Music");
    devices
}

/// A yes/no question with a confirm button label.
pub trait UserConfirm: Send + Sync {
    fn ask(&self, message: &str, title: &str, confirm_label: &str) -> bool;
}

/// A message the user has to be told.
pub trait UserNotice: Send + Sync {
    fn say(&self, message: &str, title: &str);
}

/// How to settle clashes in a transfer, keyed by `PathKey::canonicalize` of the source path, or
/// `None` when the user cancelled.
pub trait AppConflictPrompt: Send + Sync {
    fn ask(&self, plan: &TransferPlan) -> Option<Resolutions>;
}

/// What Windows looks like. The host pushes it (`set`) when the OS says it changed; the harness
/// poses it. Reading never touches the OS from here, so a scripted run cannot inherit the setting of
/// whichever machine took the screenshots.
pub trait SystemAppearanceSource: Send + Sync {
    fn current(&self) -> SystemAppearance;

    /// Records a change the host observed.
    fn set(&self, appearance: SystemAppearance);
}

/// The appearance the host last pushed; dark until it says otherwise.
pub struct PushedAppearance(Mutex<SystemAppearance>);

impl Default for PushedAppearance {
    fn default() -> Self {
        PushedAppearance(Mutex::new(SystemAppearance::DARK))
    }
}

impl SystemAppearanceSource for PushedAppearance {
    fn current(&self) -> SystemAppearance {
        *lock(&self.0)
    }

    fn set(&self, appearance: SystemAppearance) {
        *lock(&self.0) = appearance;
    }
}

pub struct Seams {
    pub launcher: Arc<dyn ProcessLauncher>,
    pub elevation: Arc<dyn ElevationLauncher>,
    pub confirm: Arc<dyn UserConfirm>,
    pub notice: Arc<dyn UserNotice>,
    pub conflicts: Arc<dyn AppConflictPrompt>,
    pub appearance: Arc<dyn SystemAppearanceSource>,
    pub index: Arc<dyn MftIndex>,
    pub sign_in_task: Arc<dyn SignInTask>,
    pub shell_new: Arc<dyn ShellNewCatalog>,
    /// Phones and cameras over MTP. The harness's is in memory.
    pub devices: Arc<dyn bb_devices::DeviceSource>,
    /// Runs a retry the user agreed to with administrator rights.
    pub elevated: ElevatedRunner,
    /// Answers a program that asked the user to choose a file here.
    pub replies: Arc<dyn ReplyChannels>,
}

impl Seams {
    /// The harness set, with the recorders the script's `assert-*` verbs read.
    pub fn harness() -> (Seams, Arc<HarnessProbes>) {
        let probes = Arc::new(HarnessProbes::default());
        let seams = Seams {
            launcher: probes.clone(),
            elevation: probes.clone(),
            confirm: probes.clone(),
            notice: probes.clone(),
            conflicts: probes.clone(),
            appearance: probes.clone(),
            index: probes.index.clone(),
            sign_in_task: Arc::new(NoSignInTask),
            shell_new: Arc::new(CannedShellNew),
            devices: canned_devices(),
            elevated: Arc::new(NoElevation),
            replies: probes.clone(),
        };
        (seams, probes)
    }

    /// What a build with no window to ask through gets: nothing is launched, elevation is declined,
    /// questions are answered "no" and clashes keep both. Used by tests of the layers above.
    pub fn unattended() -> Seams {
        let (mut seams, _) = Seams::harness();
        seams.appearance = Arc::new(PushedAppearance::default());
        seams
    }

    /// The product's: the real launcher, the real elevated-retry runner and the real index client
    /// (which only ever *attaches* at startup; the banner offers the prompt). Questions are still
    /// the unattended answers until [`interactive`](Self::interactive) puts a window behind them.
    pub fn system(data_dir: &std::path::Path) -> Seams {
        let mut seams = Seams::unattended();
        seams.launcher = Arc::new(SystemProcessLauncher::new());
        seams.sign_in_task = Arc::new(SystemSignInTask(
            bb_shell::indexing::IndexAutoStart::default(),
        ));
        seams.elevated = Arc::new(bb_shell::SystemElevation::new());
        seams.replies = Arc::new(SystemReplyChannels);
        seams.shell_new = Arc::new(SystemShellNew(
            data_dir.join(bb_settings::AppPaths::TEMPLATES_DIR_NAME),
        ));
        seams.devices = Arc::new(bb_devices::wpd::WpdDevices::new());
        seams.index = Arc::new(bb_shell::indexing::real_index_client(
            &data_dir.to_string_lossy(),
        ));
        seams
    }

    /// A window that can ask: a clash or an offer of administrator rights parks the transfer
    /// thread until the host answers (`ops_do`), and raises `Model::Conflicts` / `Model::Elevation`
    /// so the host knows to put the question up.
    pub(crate) fn interactive(
        hub: EventHub,
        questions: Arc<Questions>,
        data_dir: &std::path::Path,
    ) -> Seams {
        let mut seams = Seams::system(data_dir);
        let prompts = Arc::new(UiPrompts {
            hub,
            questions,
            ui_thread: std::thread::current().id(),
        });
        seams.conflicts = prompts.clone();
        seams.elevation = prompts.clone();
        seams.confirm = prompts.clone();
        seams.notice = prompts;
        seams
    }
}

struct UiPrompts {
    hub: EventHub,
    questions: Arc<Questions>,
    /// The thread the app was made on, which is the host's: a question asked there could never be
    /// answered, because the answer arrives through that same thread.
    ui_thread: std::thread::ThreadId,
}

impl UserConfirm for UiPrompts {
    fn ask(&self, message: &str, title: &str, confirm_label: &str) -> bool {
        if std::thread::current().id() == self.ui_thread {
            debug_assert!(false, "a confirmation asked on the UI thread: {title}");
            return false;
        }
        self.questions
            .ask_confirm(&self.hub, message, title, confirm_label)
    }
}

impl UserNotice for UiPrompts {
    fn say(&self, message: &str, title: &str) {
        self.questions.tell(&self.hub, message, title);
    }
}

impl AppConflictPrompt for UiPrompts {
    fn ask(&self, plan: &TransferPlan) -> Option<Resolutions> {
        self.questions.ask_conflicts(&self.hub, plan)
    }
}

impl ElevationLauncher for UiPrompts {
    fn offer(&self, what: &str) -> bool {
        let model = serde_json::from_str(what).unwrap_or(serde_json::Value::Null);
        self.questions.ask_elevation(&self.hub, model)
    }
}

/// Everything the harness fakes, in one object, so a script can pose an answer and read back what
/// the app tried.
pub struct HarnessProbes {
    launches: Mutex<Vec<(String, bool)>>,
    launch_requests: Mutex<Vec<LaunchRequest>>,
    replies: Arc<Mutex<Vec<(String, PosedReply)>>>,
    askers_gone: Arc<Mutex<bool>>,
    installed_apps: Mutex<HashMap<String, String>>,
    elevation_offers: Mutex<Vec<String>>,
    confirms: Mutex<Vec<String>>,
    confirm_answer: Mutex<bool>,
    notices: Mutex<Vec<String>>,
    conflict_answers: Mutex<HashMap<String, ConflictResolution>>,
    conflict_cancel: Mutex<bool>,
    conflict_asks: Mutex<usize>,
    conflict_all: Mutex<Option<ConflictResolution>>,
    conflict_names: Mutex<HashMap<String, ConflictResolution>>,
    conflict_model: Mutex<serde_json::Value>,
    appearance: Mutex<SystemAppearance>,
    /// The harness's index: `NullMftIndex` until a script poses a running helper.
    pub index: Arc<PosedIndex>,
}

impl Default for HarnessProbes {
    fn default() -> Self {
        HarnessProbes {
            launches: Mutex::default(),
            launch_requests: Mutex::default(),
            replies: Arc::default(),
            askers_gone: Arc::default(),
            installed_apps: Mutex::default(),
            elevation_offers: Mutex::default(),
            confirms: Mutex::default(),
            confirm_answer: Mutex::new(false),
            notices: Mutex::default(),
            conflict_answers: Mutex::default(),
            conflict_cancel: Mutex::new(false),
            conflict_asks: Mutex::new(0),
            conflict_all: Mutex::new(None),
            conflict_names: Mutex::default(),
            conflict_model: Mutex::new(serde_json::Value::Null),
            appearance: Mutex::new(SystemAppearance::DARK),
            index: Arc::new(PosedIndex::default()),
        }
    }
}

impl HarnessProbes {
    /// Launch attempts (path, elevated). The launcher refuses every one.
    pub fn launches(&self) -> Vec<(String, bool)> {
        lock(&self.launches).clone()
    }

    /// Every launch attempt in full: the program, its arguments and where it would have started.
    pub fn launch_requests(&self) -> Vec<LaunchRequest> {
        lock(&self.launch_requests).clone()
    }

    /// Poses another app as installed at `exe_path` (Some) or as absent (None). Nothing is
    /// installed until a script or a test says so, whatever the machine running it has.
    pub fn pose_installed_app(&self, pack_id: &str, exe_path: Option<&str>) {
        let mut apps = lock(&self.installed_apps);
        match exe_path {
            Some(path) => apps.insert(pack_id.to_uppercase(), path.to_string()),
            None => apps.remove(&pack_id.to_uppercase()),
        };
    }

    /// Every pick this run took, by reply pipe, with what its asker would have received.
    pub fn replies(&self) -> Vec<(String, PosedReply)> {
        lock(&self.replies).clone()
    }

    /// Poses every asker as having stopped waiting (its window closed, or its own Cancel).
    pub fn pose_askers_gone(&self) {
        *lock(&self.askers_gone) = true;
    }

    pub fn elevation_offers(&self) -> Vec<String> {
        lock(&self.elevation_offers).clone()
    }

    pub fn confirms(&self) -> Vec<String> {
        lock(&self.confirms).clone()
    }

    pub fn notices(&self) -> Vec<String> {
        lock(&self.notices).clone()
    }

    pub fn conflict_asks(&self) -> usize {
        *lock(&self.conflict_asks)
    }

    pub fn set_confirm_answer(&self, yes: bool) {
        *lock(&self.confirm_answer) = yes;
    }

    /// Poses the answer for the clash on `source_path`; unposed clashes take their default.
    pub fn answer_conflict(&self, source_path: &str, resolution: ConflictResolution) {
        if let Ok(key) = PathKey::canonicalize(source_path) {
            lock(&self.conflict_answers).insert(key, resolution);
        }
    }

    pub fn cancel_conflicts(&self, cancel: bool) {
        *lock(&self.conflict_cancel) = cancel;
        if cancel {
            lock(&self.conflict_names).clear();
        }
    }

    /// Answers every clash the same way from now on.
    pub fn answer_all_conflicts(&self, resolution: ConflictResolution) {
        *lock(&self.conflict_all) = Some(resolution);
        lock(&self.conflict_names).clear();
        *lock(&self.conflict_cancel) = false;
    }

    /// Answers clashes by the label the dialog shows (`photos\2024\a.jpg`, `/` or `\`) or by
    /// leaf name; what is not named keeps its default.
    pub fn answer_named_conflicts(&self, answers: HashMap<String, ConflictResolution>) {
        *lock(&self.conflict_names) = answers
            .into_iter()
            .map(|(k, v)| (crate::ops::ui::label_key(&k), v))
            .collect();
        *lock(&self.conflict_all) = None;
        *lock(&self.conflict_cancel) = false;
    }

    /// The dialog's model for the last plan that was asked about (or `conflict-plan`ned).
    pub fn last_conflict_model(&self) -> serde_json::Value {
        lock(&self.conflict_model).clone()
    }

    /// Notes a plan as the last one offered without asking.
    pub fn offer_conflicts(&self, plan: &TransferPlan) {
        *lock(&self.conflict_model) = crate::ops::ui::conflict_model(plan, "Ctrl+Z");
    }

    pub fn set_appearance(&self, appearance: SystemAppearance) {
        *lock(&self.appearance) = appearance;
    }
}

impl ProcessLauncher for HarnessProbes {
    fn launch(&self, path: &str, elevated: bool) -> Result<(), String> {
        lock(&self.launches).push((path.to_string(), elevated));
        lock(&self.launch_requests).push(LaunchRequest {
            file: path.to_string(),
            elevated,
            ..LaunchRequest::default()
        });
        Err("it was not launched: launching is refused in this run".to_string())
    }

    fn start(&self, request: &LaunchRequest) -> Result<(), String> {
        lock(&self.launches).push((request.file.clone(), request.elevated));
        lock(&self.launch_requests).push(request.clone());
        Err("it was not launched: launching is refused in this run".to_string())
    }

    fn installed_app(&self, pack_id: &str, _exe: &str) -> Option<String> {
        lock(&self.installed_apps)
            .get(&pack_id.to_uppercase())
            .cloned()
    }
}

impl ReplyChannels for HarnessProbes {
    fn connect(&self, pipe_name: &str) -> Result<Box<dyn ReplyChannel>, String> {
        let mut log = lock(&self.replies);
        log.push((pipe_name.to_string(), PosedReply::Waiting));
        Ok(Box::new(RecordedReply {
            log: self.replies.clone(),
            index: log.len() - 1,
            gone: self.askers_gone.clone(),
        }))
    }
}

impl ElevationLauncher for HarnessProbes {
    fn offer(&self, what: &str) -> bool {
        lock(&self.elevation_offers).push(what.to_string());
        false
    }
}

impl UserConfirm for HarnessProbes {
    fn ask(&self, message: &str, _title: &str, _confirm_label: &str) -> bool {
        lock(&self.confirms).push(message.to_string());
        *lock(&self.confirm_answer)
    }
}

impl UserNotice for HarnessProbes {
    fn say(&self, message: &str, _title: &str) {
        lock(&self.notices).push(message.to_string());
    }
}

impl AppConflictPrompt for HarnessProbes {
    fn ask(&self, plan: &TransferPlan) -> Option<Resolutions> {
        *lock(&self.conflict_asks) += 1;
        self.offer_conflicts(plan);
        if *lock(&self.conflict_cancel) {
            return None;
        }
        let posed = lock(&self.conflict_answers);
        let named = lock(&self.conflict_names);
        let all = *lock(&self.conflict_all);
        Some(
            plan.conflicts()
                .into_iter()
                .filter_map(|t| {
                    let key = PathKey::canonicalize(&t.source_path).ok()?;
                    let by_name = named
                        .get(&crate::ops::ui::label_key(&plan.label_for(t)))
                        .or_else(|| named.get(&crate::ops::ui::label_key(t.name())))
                        .copied();
                    let answer = by_name
                        .or_else(|| posed.get(&key).copied())
                        .or(all)
                        .unwrap_or_else(|| ConflictDefaults::for_transfer(t));
                    Some((key, answer))
                })
                .collect(),
        )
    }
}

impl SystemAppearanceSource for HarnessProbes {
    fn current(&self) -> SystemAppearance {
        *lock(&self.appearance)
    }

    fn set(&self, appearance: SystemAppearance) {
        *lock(&self.appearance) = appearance;
    }
}

/// The harness's index seam. It answers exactly as `NullMftIndex` does (no helper, nothing indexed,
/// no banner) until a script poses a running helper with `pose(true)`: presence `Running` and a
/// canned usage made of two samples, so the rows show rates as a real helper's would. Nothing here
/// starts a process or opens a pipe.
#[derive(Default)]
pub struct PosedIndex {
    running: Mutex<bool>,
    /// Root keys a script filled the index from (`index-seed`).
    indexed: Mutex<Vec<String>>,
    listeners: IndexListeners,
}

impl PosedIndex {
    pub fn pose(&self, running: bool) {
        *lock(&self.running) = running;
        self.listeners.status_changed();
        self.listeners.usage_changed();
    }

    /// Reports `root_key` as a finished volume.
    pub fn pose_indexed(&self, root_key: &str) {
        lock(&self.indexed).push(root_key.to_string());
        self.listeners.status_changed();
        self.listeners.index_refreshed(root_key);
    }

    fn is_running(&self) -> bool {
        *lock(&self.running)
    }

    fn canned_usage() -> IndexerUsage {
        let mb = 1024 * 1024;
        let earlier = ProcessUsageSample {
            pid: 4120,
            working_set: 86 * mb,
            private_bytes: 71 * mb,
            peak_working_set: 212 * mb,
            cpu_100ns: 9_000_000_000,
            read_bytes: 3_400 * mb,
            write_bytes: 610 * mb,
            handles: 312,
            uptime_ms: (3 * 60 + 12) * 60_000,
            cpus: 8,
        };
        let later = ProcessUsageSample {
            // 0.064 s over 2 s on 8 processors: 0.4% of the machine.
            cpu_100ns: earlier.cpu_100ns + 640_000,
            read_bytes: earlier.read_bytes + 2 * mb + mb / 2,
            write_bytes: earlier.write_bytes + 96 * 1024,
            uptime_ms: earlier.uptime_ms + 2_000,
            ..earlier
        };
        IndexerUsage::advance(Some(&earlier), later)
    }
}

impl MftIndex for PosedIndex {
    fn start_with(&self, mode: IndexStartMode) -> Result<(), String> {
        NullMftIndex.start_with(mode)
    }
    fn stop(&self) {
        self.pose(false);
    }
    fn any_indexed(&self) -> bool {
        !lock(&self.indexed).is_empty()
    }
    fn is_building(&self) -> bool {
        false
    }
    fn building_drives(&self) -> Vec<String> {
        Vec::new()
    }
    fn drive_progress(&self, _drive: &str) -> Option<u8> {
        None
    }
    fn completed_roots(&self) -> Vec<String> {
        lock(&self.indexed).clone()
    }
    fn presence(&self) -> IndexerPresence {
        if self.is_running() {
            IndexerPresence::Running
        } else {
            NullMftIndex.presence()
        }
    }
    fn is_indexed(&self, path_key: &str) -> bool {
        lock(&self.indexed)
            .iter()
            .any(|root| path_key == root || PathKey::is_under_key(path_key, root))
    }
    fn status_text(&self) -> String {
        String::new()
    }
    fn can_retry(&self) -> bool {
        false
    }
    fn can_start(&self) -> bool {
        false
    }
    fn retry(&self) {}
    fn change_log(&self) -> ChangeLogPolicy {
        ChangeLogPolicy::OFF
    }
    fn set_change_log(&self, _policy: ChangeLogPolicy) {}
    fn usage(&self) -> Option<IndexerUsage> {
        self.is_running().then(Self::canned_usage)
    }
    fn subscribe(&self, listener: Arc<dyn IndexListener>) -> u64 {
        self.listeners.subscribe(listener)
    }
    fn unsubscribe(&self, id: u64) {
        self.listeners.unsubscribe(id);
    }
}
